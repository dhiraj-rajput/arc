//! Inbound offer lifecycle, persistence, decline, and cancellation.

mod accept;
mod wire;

use arc_proto::{OfferReplyKind, OfferSummary, WireMessage};
use arc_safety::sanitize_display;
use arc_storage::PersistedPendingOffer;

use super::util::sanitize_note;
use super::{
    ArcEngine, Clock, CoreError, CoreEvent, DISPLAY_WIDTH_CAP, DataPlane, EventSink, Fs,
    InboundInsertOutcome, OfferAction, OfferId, OfferState, Transport, encode_hex,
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
    /// Processes an incoming offer from `from`, validating, sanitizing, deduplicating,
    /// and bounding the pending queue to [`crate::state::MAX_PENDING_OFFERS`].
    pub fn receive_offer(
        &self,
        from: EndpointId,
        summary: OfferSummary,
    ) -> Result<OfferAction, CoreError> {
        summary.validate()?;
        let now = self.clock.now_unix();
        let offer_id = summary.offer_id;

        let sanitized_names: Vec<String> = summary
            .top_names
            .iter()
            .map(|n| sanitize_display(n, DISPLAY_WIDTH_CAP))
            .collect();
        let sanitized_note = summary
            .note
            .as_deref()
            .map(|n| sanitize_display(n, DISPLAY_WIDTH_CAP));
        let file_count = summary.file_count;
        let total_bytes = summary.total_bytes;
        let expires_at_unix = summary.expires_at_unix;

        let outcome = {
            let mut guard = self.lock_state();
            guard.offers.insert_inbound(from, summary, now)?
        };

        match outcome {
            InboundInsertOutcome::Inserted { evicted } => {
                self.persist_pending_offer(from, &offer_id, now);
                if let Some(evicted_id) = evicted {
                    self.forget_pending_offer(&evicted_id);
                    self.events.emit(CoreEvent::OfferStateChanged {
                        offer_id: evicted_id,
                        state: OfferState::Expired.label(),
                        reason: Some("evicted due to pending offer cap".to_owned()),
                    });
                }
                self.events.emit(CoreEvent::OfferReceived {
                    offer_id,
                    from,
                    file_count,
                    total_bytes,
                    top_names: sanitized_names,
                    note: sanitized_note,
                    expires_at_unix,
                });
                Ok(OfferAction::Pending(offer_id))
            }
            InboundInsertOutcome::Duplicate | InboundInsertOutcome::DeclinedCooldown => {
                Ok(OfferAction::IgnoredDuplicate)
            }
        }
    }

    /// Reloads inbound offers saved by a previous run, dropping the expired ones.
    ///
    /// Offers that were accepted but never finished come back as pending, so accepting them
    /// again continues the download from the blocks already stored.
    pub fn restore_pending_offers(&self) -> Result<usize, CoreError> {
        let Some(store) = &self.store else {
            return Ok(0);
        };
        let now = self.clock.now_unix();
        let mut restored = 0usize;
        for saved in store.list_pending_offers()? {
            let summary = OfferSummary {
                offer_id: saved.offer_id,
                root_hash: saved.root_hash,
                file_count: saved.file_count,
                total_bytes: saved.total_bytes,
                top_names: saved.top_names,
                note: saved.note,
                expires_at_unix: saved.expires_at_unix,
            };
            let inserted =
                self.lock_state()
                    .offers
                    .insert_inbound(saved.from_endpoint, summary, now);
            if matches!(inserted, Ok(InboundInsertOutcome::Inserted { .. })) {
                restored = restored.saturating_add(1);
            } else {
                self.forget_pending_offer(&saved.offer_id);
            }
        }
        Ok(restored)
    }

    fn persist_pending_offer(&self, from: EndpointId, offer_id: &OfferId, now: u64) {
        let Some(store) = &self.store else {
            return;
        };
        let Some(record) = self.get_offer(offer_id) else {
            return;
        };
        let summary = record.summary;
        // Persistence is best effort: the offer stays usable in memory if the write fails.
        let _ = store.upsert_pending_offer(&PersistedPendingOffer {
            offer_id: summary.offer_id,
            from_endpoint: from,
            from_identity: None,
            root_hash: summary.root_hash,
            file_count: summary.file_count,
            total_bytes: summary.total_bytes,
            top_names: summary.top_names,
            note: summary.note,
            state: record.state.label().to_owned(),
            created_at_unix: now,
            expires_at_unix: summary.expires_at_unix,
        });
    }

    pub(in crate::engine) fn forget_pending_offer(&self, offer_id: &OfferId) {
        if let Some(store) = &self.store {
            let _ = store.remove_pending_offer(offer_id);
        }
    }

    /// Declines a pending inbound offer and notifies the sender.
    pub async fn decline_offer(&self, offer_id: OfferId, reason: &str) -> Result<(), CoreError> {
        let safe_reason = sanitize_note(reason);
        let lan_only = self.offer_lan_only(&offer_id);
        let record = self.transition_offer(
            &offer_id,
            OfferState::Declined {
                reason: safe_reason.clone(),
            },
        )?;

        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: "declined",
            reason: Some(safe_reason.clone()),
        });

        self.transport
            .send_wire(
                record.peer,
                WireMessage::OfferReply {
                    offer_id,
                    kind: OfferReplyKind::Decline {
                        reason: safe_reason,
                    },
                },
                lan_only,
            )
            .await
    }

    /// Cancels an active offer, revokes staged data on outbound cancel, and sends [`WireMessage::Cancel`].
    pub async fn cancel_offer(&self, offer_id: OfferId) -> Result<(), CoreError> {
        let now = self.clock.now_unix();
        let transfer_id = encode_hex(&offer_id);
        let lan_only = self.offer_lan_only(&offer_id);
        let never_delivered = matches!(self.offer_state(&offer_id), Some(OfferState::Queued));
        let record = {
            let mut guard = self.lock_state();
            let rec = guard
                .offers
                .transition(&offer_id, OfferState::Cancelled, now)?;
            guard.lan_only_offers.remove(&offer_id);
            if let Some(entry) = guard.transfers.get_mut(&transfer_id) {
                entry.mark_cancelled();
            }
            rec
        };

        self.forget_pending_offer(&offer_id);
        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: OfferState::Cancelled.label(),
            reason: None,
        });

        if record.direction == OfferDirection::Outbound {
            let _ = self.data_plane.revoke_share(record.summary.root_hash).await;
        }

        let sent = self
            .transport
            .send_wire(record.peer, WireMessage::Cancel { offer_id }, lan_only)
            .await;
        // A peer that never received the offer does not need to hear about the cancellation.
        if never_delivered { Ok(()) } else { sent }
    }
}
