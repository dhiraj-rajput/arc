//! Inbound `(peer, root_hash)` deduplication and decline-cooldown tracking.

use std::collections::HashMap;

use super::{DECLINE_COOLDOWN_SECS, OfferDirection};
use crate::traits::{EndpointId, OfferId, RootHash};

/// Tracks active inbound `(peer, root_hash)` offers and recent decline cooldowns.
#[derive(Debug, Default)]
pub(super) struct OfferDedupeIndex {
    active: HashMap<(EndpointId, RootHash), OfferId>,
    declined_at: HashMap<(EndpointId, RootHash), u64>,
}

impl OfferDedupeIndex {
    pub(super) fn contains_active(&self, peer: EndpointId, root_hash: RootHash) -> bool {
        self.active.contains_key(&(peer, root_hash))
    }

    pub(super) fn insert_active(
        &mut self,
        peer: EndpointId,
        root_hash: RootHash,
        offer_id: OfferId,
    ) {
        self.active.insert((peer, root_hash), offer_id);
    }

    /// Removes the active dedupe entry ONLY when `direction` is [`OfferDirection::Inbound`]
    /// and the stored entry currently belongs to `offer_id`.
    pub(super) fn remove_active_if_matches(
        &mut self,
        direction: OfferDirection,
        peer: EndpointId,
        root_hash: RootHash,
        offer_id: &OfferId,
    ) {
        if direction != OfferDirection::Inbound {
            return;
        }
        let key = (peer, root_hash);
        if self.active.get(&key) == Some(offer_id) {
            self.active.remove(&key);
        }
    }

    pub(super) fn is_in_cooldown(
        &self,
        peer: EndpointId,
        root_hash: RootHash,
        now_unix: u64,
    ) -> bool {
        self.declined_at
            .get(&(peer, root_hash))
            .is_some_and(|&declined| now_unix.saturating_sub(declined) < DECLINE_COOLDOWN_SECS)
    }

    pub(super) fn record_declined(&mut self, peer: EndpointId, root_hash: RootHash, now_unix: u64) {
        self.declined_at.insert((peer, root_hash), now_unix);
    }

    pub(super) fn prune_cooldowns(&mut self, now_unix: u64) {
        self.declined_at
            .retain(|_, declined| now_unix.saturating_sub(*declined) < DECLINE_COOLDOWN_SECS);
    }
}
