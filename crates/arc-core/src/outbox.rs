//! Persistent offline-peer offer outbox with jittered exponential backoff (`H01`, Decision D12).

use std::collections::HashMap;
use std::path::PathBuf;

use arc_proto::OfferSummary;
use arc_storage::{ArcStore, PersistedOutboxOffer};

use crate::error::CoreError;
use crate::traits::EndpointId;
use crate::traits::OfferId;

/// Initial retry delay in seconds (`1s`, §5.3).
pub const OUTBOX_BACKOFF_INITIAL_SECS: u64 = 1;

/// Maximum retry backoff interval in seconds (`5 min`, §5.3).
pub const OUTBOX_BACKOFF_CAP_SECS: u64 = 300;

/// Default outbox TTL in seconds (`24 h`, §5.3).
pub const OUTBOX_DEFAULT_TTL_SECS: u64 = 86_400;

/// Computes deterministic jittered exponential backoff (`1s` -> `300s` cap, ±25% jitter).
#[must_use]
pub const fn next_backoff_secs(attempt: u32, jitter_seed: u64) -> u64 {
    let shift = if attempt > 9 { 9 } else { attempt };
    let exp = OUTBOX_BACKOFF_INITIAL_SECS.saturating_mul(1u64 << shift);
    let base = if exp > OUTBOX_BACKOFF_CAP_SECS {
        OUTBOX_BACKOFF_CAP_SECS
    } else {
        exp
    };
    let mixed = splitmix64(jitter_seed ^ (attempt as u64));
    // Jitter multiplier between 75% and 125% (`75..=125` integer percent).
    let pct = 75u64.saturating_add(mixed % 51);
    let jittered = base.saturating_mul(pct) / 100;
    if jittered == 0 {
        1
    } else if jittered > OUTBOX_BACKOFF_CAP_SECS {
        OUTBOX_BACKOFF_CAP_SECS
    } else {
        jittered
    }
}

const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Outbound queued offer tracked for an offline contact (`H01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxItem {
    /// Recipient owning identity key.
    pub to_identity: [u8; 32],
    /// Candidate recipient endpoints to try on retry.
    pub target_endpoints: Vec<EndpointId>,
    /// Local source paths being shared.
    pub source_paths: Vec<PathBuf>,
    /// Validated wire offer summary.
    pub summary: OfferSummary,
    /// Number of failed delivery attempts so far.
    pub attempts: u32,
    /// Next retry timestamp (Unix seconds).
    pub next_retry_unix: u64,
    /// Creation timestamp (Unix seconds).
    pub created_at_unix: u64,
}

/// Outbox queue managing retries, expiration, revocation drops, and optional `ArcStore` persistence.
#[derive(Debug, Default)]
pub struct OutboxQueue {
    items: HashMap<OfferId, OutboxItem>,
    seed: u64,
}

impl OutboxQueue {
    /// Creates a new outbox queue seeded for deterministic jitter in tests/simulation.
    #[must_use]
    pub fn with_seed(seed: u64) -> Self {
        Self {
            items: HashMap::new(),
            seed,
        }
    }

    /// Rehydrates queued outbox items from persistent `ArcStore` (`H01`).
    pub fn load_from_store(store: &ArcStore, seed: u64) -> Result<Self, CoreError> {
        let persisted = store.list_outbox_offers()?;
        let mut queue = Self::with_seed(seed);
        for rec in persisted {
            let summary = OfferSummary {
                offer_id: rec.offer_id,
                root_hash: rec.root_hash,
                file_count: rec.file_count,
                total_bytes: rec.total_bytes,
                top_names: rec.top_names,
                note: rec.note,
                expires_at_unix: rec.expires_at_unix,
            };
            queue.items.insert(
                rec.offer_id,
                OutboxItem {
                    to_identity: rec.to_identity,
                    target_endpoints: rec.target_endpoints,
                    source_paths: rec.source_paths,
                    summary,
                    attempts: rec.attempts,
                    next_retry_unix: rec.next_retry_unix,
                    created_at_unix: rec.created_at_unix,
                },
            );
        }
        Ok(queue)
    }

    /// Number of active queued outbound items.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` when the outbox is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Enqueues a newly failed-to-deliver outbound offer with `OUTBOX_BACKOFF_INITIAL_SECS` backoff.
    pub fn enqueue(&mut self, item: OutboxItem, store: Option<&ArcStore>) -> Result<(), CoreError> {
        if let Some(st) = store {
            st.upsert_outbox_offer(&to_persisted(&item))?;
        }
        self.items.insert(item.summary.offer_id, item);
        Ok(())
    }

    /// Returns snapshots of all non-expired entries whose `next_retry_unix <= now_unix`.
    #[must_use]
    pub fn due_items(&self, now_unix: u64) -> Vec<OutboxItem> {
        let mut out: Vec<OutboxItem> = self
            .items
            .values()
            .filter(|i| i.next_retry_unix <= now_unix && now_unix < i.summary.expires_at_unix)
            .cloned()
            .collect();
        out.sort_by_key(|i| i.next_retry_unix);
        out
    }

    /// Records a failed retry and advances `next_retry_unix` using bounded exponential backoff.
    pub fn record_retry_failure(
        &mut self,
        offer_id: &OfferId,
        now_unix: u64,
        store: Option<&ArcStore>,
    ) -> Result<Option<u64>, CoreError> {
        let Some(item) = self.items.get_mut(offer_id) else {
            return Ok(None);
        };
        let delay = next_backoff_secs(item.attempts, self.seed);
        item.attempts = item.attempts.saturating_add(1);
        item.next_retry_unix = now_unix.saturating_add(delay);
        if item.next_retry_unix >= item.summary.expires_at_unix {
            self.items.remove(offer_id);
            if let Some(st) = store {
                let _ = st.remove_outbox_offer(offer_id);
            }
            return Ok(None);
        }
        if let Some(st) = store {
            st.upsert_outbox_offer(&to_persisted(item))?;
        }
        Ok(Some(item.next_retry_unix))
    }

    /// Removes a delivered or cancelled offer from the outbox (`H01`).
    pub fn remove(
        &mut self,
        offer_id: &OfferId,
        store: Option<&ArcStore>,
    ) -> Result<bool, CoreError> {
        let removed = self.items.remove(offer_id).is_some();
        if let Some(st) = store {
            let _ = st.remove_outbox_offer(offer_id);
        }
        Ok(removed)
    }

    /// Drops all queued offers targeted to a revoked identity (`G10`, `F05`).
    pub fn cancel_for_identity(
        &mut self,
        identity_pub: &[u8; 32],
        store: Option<&ArcStore>,
    ) -> Result<Vec<OfferId>, CoreError> {
        let matching: Vec<OfferId> = self
            .items
            .iter()
            .filter_map(|(id, item)| (&item.to_identity == identity_pub).then_some(*id))
            .collect();
        for id in &matching {
            self.items.remove(id);
            if let Some(st) = store {
                let _ = st.remove_outbox_offer(id);
            }
        }
        Ok(matching)
    }

    /// Purges expired outbox items whose `expires_at_unix <= now_unix`.
    pub fn sweep_expired(
        &mut self,
        now_unix: u64,
        store: Option<&ArcStore>,
    ) -> Result<Vec<OfferId>, CoreError> {
        let expired: Vec<OfferId> = self
            .items
            .iter()
            .filter_map(|(id, item)| (now_unix >= item.summary.expires_at_unix).then_some(*id))
            .collect();
        for id in &expired {
            self.items.remove(id);
            if let Some(st) = store {
                let _ = st.remove_outbox_offer(id);
            }
        }
        Ok(expired)
    }
}

fn to_persisted(item: &OutboxItem) -> PersistedOutboxOffer {
    PersistedOutboxOffer {
        offer_id: item.summary.offer_id,
        to_identity: item.to_identity,
        target_endpoints: item.target_endpoints.clone(),
        source_paths: item.source_paths.clone(),
        root_hash: item.summary.root_hash,
        file_count: item.summary.file_count,
        total_bytes: item.summary.total_bytes,
        top_names: item.summary.top_names.clone(),
        note: item.summary.note.clone(),
        attempts: item.attempts,
        next_retry_unix: item.next_retry_unix,
        created_at_unix: item.created_at_unix,
        expires_at_unix: item.summary.expires_at_unix,
    }
}
