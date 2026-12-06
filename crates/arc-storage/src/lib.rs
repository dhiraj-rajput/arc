#![forbid(unsafe_code)]
//! Embedded `redb` persistence for resume bitfields, transfer history, hash cache, and config.

pub mod bitfield;
pub mod error;
pub mod models;
pub mod schema;
pub mod store;

pub use bitfield::RangeBitfield;
pub use error::StorageError;
pub use models::{
    ConfigRecord, ContactBlobEntry, HashCacheEntry, HistoryFile, HistoryRecord, HistoryStatus,
    PersistedOutboxOffer, PersistedPendingOffer, ReconcileReport, ResumeRecord,
};
pub use schema::{
    CONFIG_TABLE, CONTACTS_TABLE, HASH_CACHE_TABLE, HISTORY_TABLE, META_SCHEMA_VERSION_KEY,
    META_TABLE, OUTBOX_TABLE, PENDING_OFFERS_TABLE, RESUMES_TABLE, REVOCATIONS_TABLE,
    SCHEMA_VERSION,
};
pub use store::{
    ArcStore, MAX_HISTORY_AGE_SECS, MAX_HISTORY_ENTRIES, PersistThrottle, janitor_clean_tmp,
};
