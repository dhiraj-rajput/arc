//! The bounded set of known offers.

use super::{
    DECLINE_COOLDOWN_SECS, MAX_PENDING_OFFERS, OfferDirection, OfferRecord, OfferState, encode_hex,
};
use crate::error::CoreError;
use crate::traits::{EndpointId, OfferId, RootHash};
use arc_proto::OfferSummary;
use std::collections::{HashMap, VecDeque};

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
    /// Ignored because `(peer, root_hash)` was declined within [`DECLINE_COOLDOWN_SECS`].
    DeclinedCooldown,
}

/// Bounded offer & transfer registry enforcing `L10` and `(peer, root_hash)` deduplication.
#[derive(Debug, Default)]
pub struct PendingOfferStore {
    records: HashMap<OfferId, OfferRecord>,
    pending_queue: VecDeque<OfferId>,
    active_dedupe: HashMap<(EndpointId, RootHash), OfferId>,
    declined_at: HashMap<(EndpointId, RootHash), u64>,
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

    /// Sweeps any pending or queued offers whose `expires_at_unix <= now_unix`,
    /// transitioning them to [`OfferState::Expired`]. Returns the IDs that expired.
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
                    let key = (rec.peer, rec.summary.root_hash);
                    let _ = rec.transition(OfferState::Expired, now_unix);
                    self.active_dedupe.remove(&key);
                    expired_ids.push(id);
                }
            } else {
                remaining.push_back(id);
            }
        }
        self.pending_queue = remaining;

        // Also expire non-pending non-terminal outbound/accepted offers if their TTL elapsed.
        let non_pending_expired: Vec<OfferId> = self
            .records
            .iter()
            .filter_map(|(id, rec)| {
                if !rec.state.is_terminal()
                    && !matches!(
                        rec.state,
                        OfferState::Pending | OfferState::Transferring | OfferState::Verifying
                    )
                    && now_unix >= rec.summary.expires_at_unix
                {
                    Some(*id)
                } else {
                    None
                }
            })
            .collect();

        for id in non_pending_expired {
            if let Some(rec) = self.records.get_mut(&id) {
                let key = (rec.peer, rec.summary.root_hash);
                if rec.transition(OfferState::Expired, now_unix).is_ok() {
                    if rec.direction == OfferDirection::Inbound {
                        self.active_dedupe.remove(&key);
                    }
                    expired_ids.push(id);
                }
            }
        }

        // Prune stale decline-cooldown entries.
        self.declined_at
            .retain(|_, declined| now_unix.saturating_sub(*declined) < DECLINE_COOLDOWN_SECS);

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

        let dedupe_key = (peer, summary.root_hash);
        if self.active_dedupe.contains_key(&dedupe_key) {
            return Ok(InboundInsertOutcome::Duplicate);
        }

        if let Some(&declined_ts) = self.declined_at.get(&dedupe_key)
            && now_unix.saturating_sub(declined_ts) < DECLINE_COOLDOWN_SECS
        {
            return Ok(InboundInsertOutcome::DeclinedCooldown);
        }

        let mut evicted = None;
        if self.pending_queue.len() >= MAX_PENDING_OFFERS
            && let Some(oldest_id) = self.pending_queue.pop_front()
        {
            if let Some(oldest_rec) = self.records.get_mut(&oldest_id) {
                let old_key = (oldest_rec.peer, oldest_rec.summary.root_hash);
                let _ = oldest_rec.transition(OfferState::Expired, now_unix);
                self.active_dedupe.remove(&old_key);
            }
            evicted = Some(oldest_id);
        }

        let offer_id = summary.offer_id;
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
        self.active_dedupe.insert(dedupe_key, offer_id);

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
    /// Returns `false` if the offer already finished.
    pub fn queue_outbound(
        &mut self,
        peer: EndpointId,
        summary: OfferSummary,
        now_unix: u64,
    ) -> bool {
        let offer_id = summary.offer_id;
        if self
            .records
            .get(&offer_id)
            .is_some_and(|rec| rec.state.is_terminal())
        {
            return false;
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

    /// Transitions an existing offer to `next`, checking expiry on non-terminal transitions.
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

        // Check TTL expiration when trying to accept or start transferring an expired offer.
        if !matches!(
            next,
            OfferState::Expired | OfferState::Cancelled | OfferState::Failed { .. }
        ) && now_unix >= rec.summary.expires_at_unix
        {
            let key = (rec.peer, rec.summary.root_hash);
            let _ = rec.transition(OfferState::Expired, now_unix);
            self.pending_queue.retain(|id| id != offer_id);
            self.active_dedupe.remove(&key);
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
        if snapshot.state.is_terminal() && snapshot.direction == OfferDirection::Inbound {
            let key = (snapshot.peer, snapshot.summary.root_hash);
            self.active_dedupe.remove(&key);
            if matches!(snapshot.state, OfferState::Declined { .. }) {
                self.declined_at.insert(key, now_unix);
            }
        }

        Ok(snapshot)
    }
}
