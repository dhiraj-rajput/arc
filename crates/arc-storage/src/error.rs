//! Error types for `arc-storage`.

use thiserror::Error;

/// Errors returned by [`crate::ArcStore`], [`crate::RangeBitfield`], and storage helpers.
#[derive(Debug, Error)]
pub enum StorageError {
    /// Generic `redb` error.
    #[error("redb error: {0}")]
    Redb(#[from] redb::Error),

    /// Failed opening or creating the `redb` database file.
    #[error("redb database error: {0}")]
    Database(#[from] redb::DatabaseError),

    /// Failed starting or managing a `redb` transaction.
    #[error("redb transaction error: {0}")]
    Transaction(#[from] redb::TransactionError),

    /// Failed opening or accessing a `redb` table.
    #[error("redb table error: {0}")]
    Table(#[from] redb::TableError),

    /// Failed committing a `redb` write transaction.
    #[error("redb commit error: {0}")]
    Commit(#[from] redb::CommitError),

    /// Underlying `redb` storage layer failure.
    #[error("redb storage error: {0}")]
    Storage(#[from] redb::StorageError),

    /// JSON or binary record encoding/decoding failure.
    #[error("serialization error: {0}")]
    Serialization(String),

    /// On-disk database schema version is newer than this binary supports (`I16`).
    #[error("incompatible database schema version {found} (supported <= {supported})")]
    IncompatibleSchema {
        /// Schema version found in the database `meta` table.
        found: u32,
        /// Maximum schema version supported by this build.
        supported: u32,
    },

    /// Optimistic compare-and-swap failed due to a concurrent config update (`F08`).
    #[error("config version conflict for `{key}`: expected version {expected}, actual {actual}")]
    ConfigVersionConflict {
        /// Configuration key that conflicted.
        key: String,
        /// Caller's expected version.
        expected: u64,
        /// Current version stored in the database.
        actual: u64,
    },

    /// Chunk index is outside `0..chunk_count`.
    #[error("chunk index {index} out of bounds for chunk count {chunk_count}")]
    ChunkOutOfBounds {
        /// Requested chunk index.
        index: u64,
        /// Total chunk count in the bitfield.
        chunk_count: u64,
    },

    /// Filesystem I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<serde_json::Error> for StorageError {
    fn from(err: serde_json::Error) -> Self {
        Self::Serialization(err.to_string())
    }
}
