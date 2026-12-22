//! Ticket-based fetch flow with in-flight deduplication and clock-skew tolerance (`E17`, `D09`).

use std::path::{Path, PathBuf};

use arc_proto::{DEFAULT_CLOCK_SKEW_SECS, Ticket};
use arc_safety::{sanitize_display, sanitize_rel_path};
use tokio::sync::watch;

use super::in_flight::{FetchMeta, InFlightError, InFlightGuard, InFlightOutcome, await_in_flight};
use super::{
    ArcEngine, Clock, CoreError, CoreEvent, DISPLAY_WIDTH_CAP, DataPlane, EventSink, Fs,
    GetOutcome, OfferState, TrackedTransfer, Transport, encode_hex,
};

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Decodes a share [`Ticket`] (tolerating [`DEFAULT_CLOCK_SKEW_SECS`] peer clock skew, `E17`),
    /// attaches to an active duplicate transfer if one is in flight (`D09`), verifies disk space
    /// & expiry, fetches via [`DataPlane`], and validates the resulting hash and byte count.
    pub async fn get_by_ticket(
        &self,
        encoded_ticket: &str,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let now = self.clock.now_unix();
        let ticket = Ticket::decode_with_skew(encoded_ticket, now, DEFAULT_CLOCK_SKEW_SECS)?;

        // Reject unsafe traversal names inside untrusted tickets (`C01`).
        let safe_rel = sanitize_rel_path(&ticket.file_name)?;
        let transfer_id = encode_hex(&ticket.root_hash[..16]);

        let existing_rx = {
            let guard = self.lock_state();
            guard.in_flight.get(&transfer_id).cloned()
        };
        if let Some(rx) = existing_rx {
            return await_in_flight(rx).await;
        }

        self.fs.create_dir_all(out_dir)?;
        let available = self.fs.available_space(out_dir)?;
        if available < ticket.total_bytes {
            return Err(CoreError::InsufficientSpace {
                required: ticket.total_bytes,
                available,
            });
        }

        let guard_or_rx: Result<InFlightGuard<'_>, watch::Receiver<Option<InFlightOutcome>>> = {
            let mut guard = self.lock_state();
            if let Some(rx) = guard.in_flight.get(&transfer_id).cloned() {
                Err(rx)
            } else {
                let (tx, rx) = watch::channel(None);
                guard.in_flight.insert(transfer_id.clone(), rx);
                let mut tracked =
                    TrackedTransfer::new(transfer_id.clone(), ticket.total_bytes, now);
                tracked.root_hash = Some(ticket.root_hash);
                guard.transfers.insert(transfer_id.clone(), tracked);
                Ok(InFlightGuard {
                    state: &self.state,
                    transfer_id: transfer_id.clone(),
                    tx: Some(tx),
                    completed: false,
                })
            }
        };
        let guard_handle = match guard_or_rx {
            Ok(g) => g,
            Err(rx) => return await_in_flight(rx).await,
        };

        self.persist_resume(&transfer_id, &ticket, encoded_ticket, &safe_rel, out_dir);
        let resume_id = transfer_id.clone();
        let result = self
            .execute_ticket_fetch(transfer_id, ticket, safe_rel, out_dir)
            .await;
        self.drop_resume(&resume_id);

        let outcome = match &result {
            Ok(ok) => InFlightOutcome::Ok(ok.clone()),
            Err(err) => InFlightOutcome::Err(InFlightError::from_core(err)),
        };
        guard_handle.finish(outcome);
        result
    }

    async fn execute_ticket_fetch(
        &self,
        transfer_id: String,
        ticket: Ticket,
        safe_rel: PathBuf,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let meta = FetchMeta {
            transfer_id: transfer_id.clone(),
            expected_hash: ticket.root_hash,
            expected_bytes: ticket.total_bytes,
            peer_hex: encode_hex(&ticket.endpoint_id),
            file_name: sanitize_display(&ticket.file_name, DISPLAY_WIDTH_CAP),
            intended_dest: out_dir.join(&safe_rel),
            rel_path: safe_rel,
        };

        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.clone(),
            state: OfferState::Transferring.label(),
            bytes_transferred: 0,
            total_bytes: meta.expected_bytes,
        });

        let report = |bytes| self.report_progress(&transfer_id, bytes);
        let fetch = || {
            self.data_plane
                .fetch_by_ticket(ticket.clone(), out_dir.to_path_buf(), &report)
        };
        let fetched = match self.run_interruptible(&transfer_id, fetch).await {
            Ok(res) => res,
            Err(CoreError::Cancelled) => {
                self.record_cancelled_history(&meta, None);
                return Err(CoreError::Cancelled);
            }
            Err(err) => {
                let reason = sanitize_display(&err.to_string(), DISPLAY_WIDTH_CAP);
                self.fail_transfer_state(&transfer_id);
                self.record_failed_history(&meta, reason.clone());
                self.events.emit(CoreEvent::TransferFailed {
                    transfer_id,
                    reason,
                });
                return Err(err);
            }
        };

        self.finalize_fetched_transfer(&meta, fetched, true, true, None)
    }
}
