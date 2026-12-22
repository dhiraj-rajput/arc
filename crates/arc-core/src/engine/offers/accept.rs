//! Inbound offer acceptance, preflight checks, download execution, and sender reporting.

use std::path::{Path, PathBuf};

use arc_proto::{OfferReplyKind, WireMessage};
use arc_safety::{sanitize_component, sanitize_display, sanitize_rel_path};
use tokio::sync::watch;

use super::super::in_flight::{
    FetchMeta, InFlightError, InFlightGuard, InFlightOutcome, await_in_flight,
};
use super::super::util::sanitize_note;
use super::super::{
    ArcEngine, Clock, CoreError, CoreEvent, DISPLAY_WIDTH_CAP, DataPlane, EventSink, Fs,
    GetOutcome, OfferId, OfferRecord, OfferState, TrackedTransfer, Transport, encode_hex,
};
use crate::traits::EndpointId;

enum AcceptSlot<'a> {
    Attach(watch::Receiver<Option<InFlightOutcome>>),
    Started(Box<OfferRecord>, InFlightGuard<'a>),
}

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Accepts a pending inbound offer, sends the acceptance reply, and downloads + verifies payload.
    ///
    /// Atomically transitions `Pending -> Accepted` and inserts the `in_flight` handle under one
    /// lock so concurrent duplicate requests for the same `offer_id` attach cleanly (`D09`).
    pub async fn accept_offer(
        &self,
        offer_id: OfferId,
        selection: Option<Vec<usize>>,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let transfer_id = encode_hex(&offer_id);
        let now = self.clock.now_unix();
        let lan_only = self.offer_lan_only(&offer_id);

        let slot = {
            let mut guard = self.lock_state();
            if let Some(rx) = guard.in_flight.get(&transfer_id).cloned() {
                AcceptSlot::Attach(rx)
            } else {
                let record = match guard.offers.transition(
                    &offer_id,
                    OfferState::Accepted {
                        selection: selection.clone(),
                    },
                    now,
                ) {
                    Ok(rec) => rec,
                    Err(err) => {
                        let expired = matches!(err, CoreError::OfferExpired { .. });
                        drop(guard);
                        if expired {
                            self.forget_pending_offer(&offer_id);
                        }
                        return Err(err);
                    }
                };
                let (tx, rx) = watch::channel(None);
                guard.in_flight.insert(transfer_id.clone(), rx);
                let mut tracked =
                    TrackedTransfer::new(transfer_id.clone(), record.summary.total_bytes, now);
                tracked.root_hash = Some(record.summary.root_hash);
                guard.transfers.insert(transfer_id.clone(), tracked);
                let handle = InFlightGuard {
                    state: &self.state,
                    transfer_id: transfer_id.clone(),
                    tx: Some(tx),
                    completed: false,
                };
                AcceptSlot::Started(Box::new(record), handle)
            }
        };

        let (record, guard_handle) = match slot {
            AcceptSlot::Attach(rx) => return await_in_flight(rx).await,
            AcceptSlot::Started(rec, handle) => (*rec, handle),
        };

        let peer = record.peer;
        let result = self
            .run_accepted_offer(offer_id, transfer_id, record, selection, out_dir)
            .await;

        let outcome = match &result {
            Ok(ok) => InFlightOutcome::Ok(ok.clone()),
            Err(err) => InFlightOutcome::Err(InFlightError::from_core(err)),
        };
        guard_handle.finish(outcome);

        self.report_to_sender(peer, offer_id, lan_only, &result)
            .await;
        result
    }

    async fn run_accepted_offer(
        &self,
        offer_id: OfferId,
        transfer_id: String,
        record: OfferRecord,
        selection: Option<Vec<usize>>,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        if let Err(err) = self.fs.create_dir_all(out_dir) {
            self.fail_offer(&offer_id, &err.to_string());
            self.fail_transfer_state(&transfer_id);
            return Err(err);
        }
        let available = match self.fs.available_space(out_dir) {
            Ok(avail) => avail,
            Err(err) => {
                self.fail_offer(&offer_id, &err.to_string());
                self.fail_transfer_state(&transfer_id);
                return Err(err);
            }
        };
        if available < record.summary.total_bytes {
            self.fail_offer(
                &offer_id,
                &format!(
                    "insufficient space: need {}, have {}",
                    record.summary.total_bytes, available
                ),
            );
            self.fail_transfer_state(&transfer_id);
            return Err(CoreError::InsufficientSpace {
                required: record.summary.total_bytes,
                available,
            });
        }

        let resume_id = transfer_id.clone();
        let result = self
            .execute_offer_fetch(offer_id, transfer_id, record, selection, out_dir)
            .await;
        self.drop_resume(&resume_id);
        result
    }

    async fn execute_offer_fetch(
        &self,
        offer_id: OfferId,
        transfer_id: String,
        record: OfferRecord,
        selection: Option<Vec<usize>>,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let file_name = record.summary.top_names.first().map_or_else(
            || "offer".to_owned(),
            |n| sanitize_display(n, DISPLAY_WIDTH_CAP),
        );
        let dest_rel = sanitize_rel_path(&file_name)
            .unwrap_or_else(|_| PathBuf::from(sanitize_component(&file_name)));
        let meta = FetchMeta {
            transfer_id: transfer_id.clone(),
            expected_hash: record.summary.root_hash,
            expected_bytes: record.summary.total_bytes,
            peer_hex: format!("recv:{}", encode_hex(&record.peer)),
            file_name,
            intended_dest: out_dir.join(&dest_rel),
            rel_path: dest_rel,
        };

        self.persist_offer_resume(
            &transfer_id,
            &record,
            &meta.file_name,
            &meta.rel_path,
            out_dir,
        );

        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: "accepted",
            reason: None,
        });

        if let Err(err) = self
            .transport
            .accept_offer(record.peer, offer_id, selection.clone())
            .await
        {
            self.fail_offer(&offer_id, &err.to_string());
            self.fail_transfer_state(&transfer_id);
            return Err(err);
        }

        self.transition_offer(&offer_id, OfferState::Transferring)?;
        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.clone(),
            state: OfferState::Transferring.label(),
            bytes_transferred: 0,
            total_bytes: meta.expected_bytes,
        });

        let check_size = selection.is_none();
        let report = |bytes| self.report_progress(&meta.transfer_id, bytes);
        let fetch = || {
            self.data_plane.fetch_offer(
                record.peer,
                record.summary.clone(),
                selection.clone(),
                out_dir.to_path_buf(),
                &report,
            )
        };
        let fetched = match self.run_interruptible(&meta.transfer_id, fetch).await {
            Ok(res) => res,
            Err(CoreError::Cancelled) => {
                self.record_cancelled_history(&meta, Some(offer_id));
                return Err(CoreError::Cancelled);
            }
            Err(err) => {
                let reason = sanitize_display(&err.to_string(), DISPLAY_WIDTH_CAP);
                self.fail_offer(&offer_id, &reason);
                self.fail_transfer_state(&transfer_id);
                self.record_failed_history(&meta, reason.clone());
                self.events.emit(CoreEvent::TransferFailed {
                    transfer_id,
                    reason,
                });
                return Err(err);
            }
        };

        self.finalize_fetched_transfer(&meta, fetched, check_size, false, Some(offer_id))
    }

    /// Tells the sender how an accepted offer ended. Best effort: the local result stands
    /// even if the sender has gone offline.
    async fn report_to_sender(
        &self,
        peer: EndpointId,
        offer_id: OfferId,
        lan_only: bool,
        result: &Result<GetOutcome, CoreError>,
    ) {
        let message = match result {
            Ok(_) => WireMessage::OfferReply {
                offer_id,
                kind: OfferReplyKind::Completed,
            },
            Err(CoreError::Cancelled) => WireMessage::Cancel { offer_id },
            Err(err) => WireMessage::OfferReply {
                offer_id,
                kind: OfferReplyKind::Failed {
                    reason: sanitize_note(&err.to_string()),
                },
            },
        };
        let _ = self.transport.send_wire(peer, message, lan_only).await;
    }
}
