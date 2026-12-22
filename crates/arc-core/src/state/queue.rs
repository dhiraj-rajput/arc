//! The bounded set of known offers.

use std::collections::{HashMap, VecDeque};

use arc_proto::OfferSummary;

use super::dedupe::OfferDedupeIndex;
use super::{MAX_PENDING_OFFERS, OfferDirection, OfferRecord, OfferState, encode_hex};
use crate::error::CoreError;
use crate::traits::{EndpointId, OfferId};

/// Maximum number of terminal offer records retained in memory before oldest-first eviction.
const MAX_TERMINAL_RECORDS: usize = 256;

/// Outcome of attempting to insert an inbound offer into [`PendingOfferStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboundInsertOutcome {
    /// Inserted into the pending queue (optionally evicting the oldest offer to satisfy `L10`).
    Inserted {
        /// Oldest offer evicted to keep pending queue capped at [`MAX_PENDING_OFFERS`].
        evicted: Option<OfferId>,
    },
    /// Ignored because the `offer_id` or active `(peer, root_hash)` already exists (`A06`).
    Duplicate,
    /// Ignored because `(peer, root_hash)` was declined within [`crate::DECLINE_COOLDOWN_SECS`].
    DeclinedCooldown,
}

/// Bounded offer & transfer registry enforcing `L10`, `(peer, root_hash)` deduplication,
/// and terminal-record eviction.
#[derive(Debug, Default)]
pub struct PendingOfferStore {
    records: HashMap<OfferId, OfferRecord>,
    pending_queue: VecDeque<OfferId>,
    dedupe: OfferDedupeIndex,
    terminal_order: VecDeque<OfferId>,
}

impl PendingOfferStore {
    /// Creates an empty offer store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of offers currently in the pending queue (always `<= MAX_PENDING_OFFERS`).
    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.pending_queue.len()
    }

    /// Returns a snapshot of all currently pending offer records in FIFO order.
    #[must_use]
    pub fn pending_offers(&self) -> Vec<OfferRecord> {
        self.pending_queue
            .iter()
            .filter_map(|id| self.records.get(id).cloned())
            .collect()
    }

    /// Looks up any tracked offer record by ID.
    #[must_use]
    pub fn get(&self, offer_id: &OfferId) -> Option<&OfferRecord> {
        self.records.get(offer_id)
    }

    /// Returns `true` if an offer with `offer_id` is currently tracked.
    #[must_use]
    pub fn contains(&self, offer_id: &OfferId) -> bool {
        self.records.contains_key(offer_id)
    }

    /// Returns IDs of all non-terminal offers belonging to any endpoint in `peers` (`F05`).
    #[must_use]
    pub fn non_terminal_offers_for_peers(&self, peers: &[EndpointId]) -> Vec<OfferId> {
        self.records
            .iter()
            .filter_map(|(id, rec)| {
                (!rec.state.is_terminal() && peers.contains(&rec.peer)).then_some(*id)
            })
            .collect()
    }

    /// Sweeps any unaccepted pending or queued offers whose `expires_at_unix <= now_unix`,
    /// transitioning them to [`OfferState::Expired`]. Offers already in `Accepted`,
    /// `Transferring`, or `Verifying` are never expired mid-transfer.
    pub fn sweep_expired(&mut self, now_unix: u64) -> Vec<OfferId> {
        let mut expired_ids = Vec::new();

        // Check pending queue first in oldest-first order.
        let mut remaining = VecDeque::with_capacity(self.pending_queue.len());
        while let Some(id) = self.pending_queue.pop_front() {
            let is_expired = self
                .records
                .get(&id)
                .is_some_and(|rec| now_unix >= rec.summary.expires_at_unix);
            if is_expired {
                if let Some(rec) = self.records.get_mut(&id) {
                    let dir = rec.direction;
                    let peer = rec.peer;
                    let root_hash = rec.summary.root_hash;
                    let _ = rec.transition(OfferState::Expired, now_unix);
                    self.dedupe
                        .remove_active_if_matches(dir, peer, root_hash, &id);
                    expired_ids.push(id);
                }
            } else {
                remaining.push_back(id);
            }
        }
        self.pending_queue = remaining;

        // Also expire unaccepted outbound/queued/delivered offers whose TTL elapsed.
        // Never expire once Accepted, Transferring, or Verifying.
        let non_pending_expired: Vec<OfferId> = self
            .records
            .iter()
            .filter_map(|(id, rec)| {
                if matches!(
                    rec.state,
                    OfferState::Created | OfferState::Queued | OfferState::Delivered
                ) && now_unix >= rec.summary.expires_at_unix
                {
                    Some(*id)
                } else {
                    None
                }
            })
            .collect();

        for id in non_pending_expired {
            if let Some(rec) = self.records.get_mut(&id) {
                let dir = rec.direction;
                let peer = rec.peer;
                let root_hash = rec.summary.root_hash;
                if rec.transition(OfferState::Expired, now_unix).is_ok() {
                    self.dedupe
                        .remove_active_if_matches(dir, peer, root_hash, &id);
                    expired_ids.push(id);
                }
            }
        }

        for &id in &expired_ids {
            self.record_terminal(id);
        }

        self.dedupe.prune_cooldowns(now_unix);
        expired_ids
    }

    /// Inserts an inbound offer, enforcing expiry, `(peer, root_hash)` dedupe, decline cooldown,
    /// and the [`MAX_PENDING_OFFERS`] cap (`L10`: oldest expired first).
    pub fn insert_inbound(
        &mut self,
        peer: EndpointId,
        summary: OfferSummary,
        now_unix: u64,
    ) -> Result<InboundInsertOutcome, CoreError> {
        if now_unix >= summary.expires_at_unix {
            return Err(CoreError::OfferExpired {
                offer_id: encode_hex(&summary.offer_id),
            });
        }

        // Purge already-expired offers first before evaluating capacity.
        let _ = self.sweep_expired(now_unix);

        if self.records.contains_key(&summary.offer_id) {
            return Ok(InboundInsertOutcome::Duplicate);
        }

        if self.dedupe.contains_active(peer, summary.root_hash) {
            return Ok(InboundInsertOutcome::Duplicate);
        }

        if self
            .dedupe
            .is_in_cooldown(peer, summary.root_hash, now_unix)
        {
            return Ok(InboundInsertOutcome::DeclinedCooldown);
        }

        let mut evicted = None;
        if self.pending_queue.len() >= MAX_PENDING_OFFERS
            && let Some(oldest_id) = self.pending_queue.pop_front()
        {
            if let Some(oldest_rec) = self.records.get_mut(&oldest_id) {
                let dir = oldest_rec.direction;
                let old_peer = oldest_rec.peer;
                let old_hash = oldest_rec.summary.root_hash;
                let _ = oldest_rec.transition(OfferState::Expired, now_unix);
                self.dedupe
                    .remove_active_if_matches(dir, old_peer, old_hash, &oldest_id);
            }
            self.record_terminal(oldest_id);
            evicted = Some(oldest_id);
        }

        let offer_id = summary.offer_id;
        let root_hash = summary.root_hash;
        let mut record = OfferRecord {
            peer,
            direction: OfferDirection::Inbound,
            summary,
            state: OfferState::Delivered,
            created_at_unix: now_unix,
            updated_at_unix: now_unix,
        };
        record.transition(OfferState::Pending, now_unix)?;

        self.records.insert(offer_id, record);
        self.pending_queue.push_back(offer_id);
        self.dedupe.insert_active(peer, root_hash, offer_id);

        Ok(InboundInsertOutcome::Inserted { evicted })
    }

    /// Registers a newly created outbound offer in [`OfferState::Created`].
    pub fn insert_outbound(
        &mut self,
        peer: EndpointId,
        summary: OfferSummary,
        now_unix: u64,
    ) -> Result<(), CoreError> {
        let offer_id = summary.offer_id;
        if self.records.contains_key(&offer_id) {
            return Err(CoreError::DuplicateOffer {
                offer_id: encode_hex(&offer_id),
            });
        }

        let record = OfferRecord {
            peer,
            direction: OfferDirection::Outbound,
            summary,
            state: OfferState::Created,
            created_at_unix: now_unix,
            updated_at_unix: now_unix,
        };
        self.records.insert(offer_id, record);
        Ok(())
    }

    /// Registers (or retargets) an outbound offer awaiting delivery to `peer`.
    /// Returns `false` if the offer is already delivered, active, inbound, or terminal.
    pub fn queue_outbound(
        &mut self,
        peer: EndpointId,
        summary: OfferSummary,
        now_unix: u64,
    ) -> bool {
        let offer_id = summary.offer_id;
        if let Some(existing) = self.records.get(&offer_id) {
            let can_requeue = existing.direction == OfferDirection::Outbound
                && matches!(existing.state, OfferState::Created | OfferState::Queued);
            if !can_requeue {
                return false;
            }
        }
        self.records.insert(
            offer_id,
            OfferRecord {
                peer,
                direction: OfferDirection::Outbound,
                summary,
                state: OfferState::Queued,
                created_at_unix: now_unix,
                updated_at_unix: now_unix,
            },
        );
        true
    }

    /// Transitions an existing offer to `next`, checking expiry only while the offer
    /// is still unaccepted (`Created`, `Queued`, `Delivered`, `Pending`).
    pub fn transition(
        &mut self,
        offer_id: &OfferId,
        next: OfferState,
        now_unix: u64,
    ) -> Result<OfferRecord, CoreError> {
        let rec = self
            .records
            .get_mut(offer_id)
            .ok_or_else(|| CoreError::OfferNotFound {
                offer_id: encode_hex(offer_id),
            })?;

        let is_pre_accept = matches!(
            rec.state,
            OfferState::Created | OfferState::Queued | OfferState::Delivered | OfferState::Pending
        );

        // Enforce TTL only before acceptance; once Accepted/Transferring/Verifying, finish cleanly.
        if is_pre_accept
            && !matches!(
                next,
                OfferState::Expired | OfferState::Cancelled | OfferState::Failed { .. }
            )
            && now_unix >= rec.summary.expires_at_unix
        {
            let dir = rec.direction;
            let peer = rec.peer;
            let root_hash = rec.summary.root_hash;
            let _ = rec.transition(OfferState::Expired, now_unix);
            self.pending_queue.retain(|id| id != offer_id);
            self.dedupe
                .remove_active_if_matches(dir, peer, root_hash, offer_id);
            self.record_terminal(*offer_id);
            return Err(CoreError::OfferExpired {
                offer_id: encode_hex(offer_id),
            });
        }

        rec.transition(next, now_unix)?;
        let snapshot = rec.clone();

        if !matches!(snapshot.state, OfferState::Pending) {
            self.pending_queue.retain(|id| id != offer_id);
        }

        // Dedupe and cooldown protect the local pending queue, so only inbound offers count.
        if snapshot.state.is_terminal() {
            self.dedupe.remove_active_if_matches(
                snapshot.direction,
                snapshot.peer,
                snapshot.summary.root_hash,
                offer_id,
            );
            if snapshot.direction == OfferDirection::Inbound
                && matches!(snapshot.state, OfferState::Declined { .. })
            {
                self.dedupe
                    .record_declined(snapshot.peer, snapshot.summary.root_hash, now_unix);
            }
            self.record_terminal(*offer_id);
        }

        Ok(snapshot)
    }

    fn record_terminal(&mut self, offer_id: OfferId) {
        self.terminal_order.push_back(offer_id);
        while self.terminal_order.len() > MAX_TERMINAL_RECORDS {
            if let Some(oldest) = self.terminal_order.pop_front()
                && self
                    .records
                    .get(&oldest)
                    .is_some_and(|rec| rec.state.is_terminal())
            {
                self.records.remove(&oldest);
            }
        }
    }
}
