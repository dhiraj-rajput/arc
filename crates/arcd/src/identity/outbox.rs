//! Saved retries for contacts that were offline.

use super::DaemonIdentityManager;
use arc_core::{CoreError, OfferId, OutboxItem};
use arc_storage::ArcStore;

impl DaemonIdentityManager {
    /// Enqueues an undelivered offer for offline contact retry (`H01`).
    pub fn enqueue_outbox(&self, store: &ArcStore, item: OutboxItem) -> Result<(), CoreError> {
        let mut guard = self.lock();
        guard.outbox.enqueue(item, Some(store))
    }

    /// Drains due outbox entries for retry processing.
    #[must_use]
    pub fn due_outbox_items(&self, now_unix: u64) -> Vec<OutboxItem> {
        let guard = self.lock();
        guard.outbox.due_items(now_unix)
    }

    /// Drops a saved retry. Returns `true` if one existed.
    #[must_use]
    pub fn cancel_outbox(&self, store: &ArcStore, offer_id: &OfferId) -> bool {
        let mut guard = self.lock();
        guard.outbox.remove(offer_id, Some(store)).unwrap_or(false)
    }

    /// Marks an outbox item as delivered (`H01`).
    pub fn mark_outbox_delivered(&self, store: &ArcStore, offer_id: &OfferId) {
        let mut guard = self.lock();
        let _ = guard.outbox.remove(offer_id, Some(store));
    }

    /// Advances exponential backoff after failed retry (`H01`).
    pub fn mark_outbox_retry_failed(&self, store: &ArcStore, offer_id: &OfferId, now_unix: u64) {
        let mut guard = self.lock();
        let _ = guard
            .outbox
            .record_retry_failure(offer_id, now_unix, Some(store));
    }

    /// Purges expired outbox entries whose `expires_at_unix <= now_unix`.
    #[must_use]
    pub fn sweep_expired_outbox(&self, store: &ArcStore, now_unix: u64) -> Vec<OfferId> {
        let mut guard = self.lock();
        guard
            .outbox
            .sweep_expired(now_unix, Some(store))
            .unwrap_or_default()
    }
}
