//! Control-plane wire message dispatch and outbound offer settlement.

use arc_proto::{OfferReplyKind, ProtoError, WireMessage, check_protocol_version};
use arc_safety::sanitize_display;
use arc_storage::{HistoryRecord, HistoryStatus};

use super::super::{
    ArcEngine, Clock, CoreError, CoreEvent, DISPLAY_WIDTH_CAP, DataPlane, EventSink, Fs, OfferId,
    OfferRecord, OfferState, TransferLifecycle, Transport, encode_hex,
};
use crate::state::OfferDirection;
use crate::traits::EndpointId;

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Processes an incoming control-plane [`WireMessage`] from `from`.
    pub fn handle_wire_message(&self, from: EndpointId, msg: WireMessage) -> Result<(), CoreError> {
        msg.validate()?;
        let now = self.clock.now_unix();

        match msg {
            WireMessage::Hello { version, .. } => {
                check_protocol_version(version)?;
                Ok(())
            }
            WireMessage::Offer(summary) => {
                let _ = self.receive_offer(from, summary)?;
                Ok(())
            }
            WireMessage::OfferReply { offer_id, kind } => {
                self.apply_offer_reply(from, offer_id, kind)
            }
            WireMessage::Cancel { offer_id } => self.apply_peer_cancel(from, offer_id, now),
            WireMessage::PairInit { .. }
            | WireMessage::PairResponse { .. }
            | WireMessage::PairConfirm { .. }
            | WireMessage::PairReject { .. } => Ok(()),
        }
    }

    /// Applies the receiver's answer to an offer this node sent.
    fn apply_offer_reply(
        &self,
        from: EndpointId,
        offer_id: OfferId,
        kind: OfferReplyKind,
    ) -> Result<(), CoreError> {
        let now = self.clock.now_unix();
        let record = {
            let mut guard = self.lock_state();
            let known = guard
                .offers
                .get(&offer_id)
                .filter(|r| r.peer == from && r.direction == OfferDirection::Outbound)
                .map(|r| r.state.clone());
            let Some(state) = known else {
                return Err(CoreError::OfferNotFound {
                    offer_id: encode_hex(&offer_id),
                });
            };
            if matches!(kind, OfferReplyKind::Defer) {
                return Ok(());
            }
            // A reply can overtake our own bookkeeping for the send that triggered it.
            if matches!(state, OfferState::Queued) {
                let _ = guard
                    .offers
                    .transition(&offer_id, OfferState::Delivered, now);
            }
            let _ = guard.offers.transition(&offer_id, OfferState::Pending, now);

            let next = match kind {
                OfferReplyKind::Accept { selection } => OfferState::Accepted {
                    selection: selection_from_wire(selection)?,
                },
                OfferReplyKind::Decline { reason } => OfferState::Declined {
                    reason: sanitize_display(&reason, DISPLAY_WIDTH_CAP),
                },
                OfferReplyKind::Failed { reason } => OfferState::Failed {
                    reason: sanitize_display(&reason, DISPLAY_WIDTH_CAP),
                },
                OfferReplyKind::Completed => {
                    // Walk through the steps even if the `Accept` reply never reached us.
                    for step in [
                        OfferState::Accepted { selection: None },
                        OfferState::Transferring,
                        OfferState::Verifying,
                    ] {
                        let _ = guard.offers.transition(&offer_id, step, now);
                    }
                    OfferState::Complete
                }
                OfferReplyKind::Defer => return Ok(()),
            };
            let rec = guard.offers.transition(&offer_id, next, now)?;
            if rec.state.is_terminal() {
                guard.lan_only_offers.remove(&offer_id);
            }
            rec
        };

        let reason = match &record.state {
            OfferState::Declined { reason } | OfferState::Failed { reason } => Some(reason.clone()),
            _ => None,
        };
        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: record.state.label(),
            reason: reason.clone(),
        });
        self.settle_outbound_transfer(&record, reason);
        Ok(())
    }

    fn apply_peer_cancel(
        &self,
        from: EndpointId,
        offer_id: OfferId,
        now: u64,
    ) -> Result<(), CoreError> {
        let record = {
            let mut guard = self.lock_state();
            if guard.offers.get(&offer_id).is_none_or(|r| r.peer != from) {
                return Err(CoreError::OfferNotFound {
                    offer_id: encode_hex(&offer_id),
                });
            }
            let record = guard
                .offers
                .transition(&offer_id, OfferState::Cancelled, now)?;
            guard.lan_only_offers.remove(&offer_id);
            if let Some(entry) = guard.transfers.get_mut(&encode_hex(&offer_id)) {
                entry.mark_cancelled();
            }
            record
        };
        self.forget_pending_offer(&offer_id);
        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: OfferState::Cancelled.label(),
            reason: Some("cancelled by peer".to_owned()),
        });
        if record.direction == OfferDirection::Outbound {
            self.record_outbound_history(&record, HistoryStatus::Cancelled, None);
            self.events.emit(CoreEvent::TransferFailed {
                transfer_id: encode_hex(&offer_id),
                reason: "cancelled by peer".to_owned(),
            });
        }
        Ok(())
    }

    /// Moves the sender's tracked transfer to match a reply and records finished sends.
    fn settle_outbound_transfer(&self, record: &OfferRecord, reason: Option<String>) {
        let transfer_id = encode_hex(&record.summary.offer_id);
        let (lifecycle, status) = match record.state {
            OfferState::Complete => (TransferLifecycle::Completed, Some(HistoryStatus::Completed)),
            OfferState::Declined { .. } | OfferState::Failed { .. } => {
                (TransferLifecycle::Failed, Some(HistoryStatus::Failed))
            }
            _ => (TransferLifecycle::Active, None),
        };
        {
            let mut guard = self.lock_state();
            if let Some(entry) = guard.transfers.get_mut(&transfer_id)
                && !entry.state.is_terminal()
            {
                entry.state = lifecycle;
                if lifecycle == TransferLifecycle::Completed {
                    entry.bytes_transferred = entry.total_bytes;
                }
                entry.notify.notify_waiters();
            }
        }
        let Some(status) = status else {
            return;
        };
        self.record_outbound_history(record, status, reason.clone());
        self.events.emit(if status == HistoryStatus::Completed {
            CoreEvent::TransferComplete {
                transfer_id,
                files_received: record.summary.file_count,
                bytes_received: record.summary.total_bytes,
            }
        } else {
            CoreEvent::TransferFailed {
                transfer_id,
                reason: reason.unwrap_or_else(|| "transfer failed".to_owned()),
            }
        });
    }

    fn record_outbound_history(
        &self,
        record: &OfferRecord,
        status: HistoryStatus,
        error_reason: Option<String>,
    ) {
        let transfer_id = encode_hex(&record.summary.offer_id);
        let source = self
            .lock_state()
            .transfers
            .get(&transfer_id)
            .and_then(|t| t.source_path.clone());
        let history = HistoryRecord {
            transfer_id,
            peer_id: format!("send:{}", encode_hex(&record.peer)),
            file_name: record
                .summary
                .top_names
                .first()
                .map_or_else(|| "share".to_owned(), Clone::clone),
            dest_path: source.unwrap_or_default(),
            total_bytes: record.summary.total_bytes,
            root_hash: record.summary.root_hash,
            status,
            completed_at_unix: self.clock.now_unix(),
            error_reason,
            files: Vec::new(),
        };
        let _ = self.append_history_if_store(&history, false);
    }
}

/// Converts wire-level `Option<Vec<u32>>` selection indices into platform `Option<Vec<usize>>`.
fn selection_from_wire(selection: Option<Vec<u32>>) -> Result<Option<Vec<usize>>, CoreError> {
    selection
        .map(|indices| {
            indices
                .into_iter()
                .map(|idx| {
                    usize::try_from(idx).map_err(|_| {
                        CoreError::Proto(ProtoError::Decode(
                            "selection index exceeds platform usize".to_owned(),
                        ))
                    })
                })
                .collect::<Result<Vec<usize>, CoreError>>()
        })
        .transpose()
}
