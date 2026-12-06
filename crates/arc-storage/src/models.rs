//! Persistence data models for resume state, history, hash cache, and config.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::bitfield::RangeBitfield;
use crate::error::StorageError;

/// Persisted state for an active or paused resumable transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeRecord {
    /// Unique transfer identifier (typically hex-encoded offer ID).
    pub transfer_id: String,
    /// Expected BLAKE3 root hash of the transfer payload.
    pub root_hash: [u8; 32],
    /// Remote peer endpoint identifier.
    pub peer_id: String,
    /// Sanitized file name for display/diagnostics.
    pub file_name: String,
    /// Expected final byte length of the destination file.
    pub total_bytes: u64,
    /// Fixed chunk size in bytes used for the bitfield.
    pub chunk_size: u64,
    /// Total number of chunks covered by `bitfield_bytes`.
    pub chunk_count: u64,
    /// Serialized [`RangeBitfield`] bytes.
    pub bitfield_bytes: Vec<u8>,
    /// Temporary `.partial` file path inside `.arc-tmp`.
    pub temp_path: PathBuf,
    /// Final published destination file path.
    pub dest_path: PathBuf,
    /// Whether the transfer is currently paused (`D12`).
    pub paused: bool,
    /// Unix timestamp (seconds) when the transfer record was created.
    pub created_at_unix: u64,
    /// Unix timestamp (seconds) of the last persisted update.
    pub updated_at_unix: u64,
    /// The share ticket this download was started from. A record that has one is restarted
    /// when the daemon starts again (older records do not have it).
    #[serde(default)]
    pub ticket: Option<String>,
    /// The folder the download is published into, used when it is restarted.
    #[serde(default)]
    pub out_dir: Option<PathBuf>,
}

impl ResumeRecord {
    /// Decodes the embedded [`RangeBitfield`].
    pub fn bitfield(&self) -> Result<RangeBitfield, StorageError> {
        RangeBitfield::from_bytes(self.chunk_count, &self.bitfield_bytes)
    }

    /// Encodes and stores `bitfield` into this record.
    pub fn set_bitfield(&mut self, bitfield: &RangeBitfield) {
        self.chunk_count = bitfield.chunk_count();
        self.bitfield_bytes = bitfield.to_bytes();
    }
}

/// Terminal outcome recorded in transfer history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryStatus {
    /// Transfer finished, verified, and published cleanly.
    Completed,
    /// Transfer terminated with an error.
    Failed,
    /// Transfer was cancelled by sender or receiver.
    Cancelled,
}

/// Completed, failed, or cancelled transfer history entry (`L05`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryRecord {
    /// Unique transfer identifier.
    pub transfer_id: String,
    /// Remote peer endpoint identifier.
    pub peer_id: String,
    /// Sanitized file name.
    pub file_name: String,
    /// Final destination path (or intended destination for failed/cancelled transfers).
    pub dest_path: PathBuf,
    /// Payload size in bytes.
    pub total_bytes: u64,
    /// Expected BLAKE3 root hash (`D18`, `arc verify`).
    pub root_hash: [u8; 32],
    /// Terminal status of the transfer.
    pub status: HistoryStatus,
    /// Unix timestamp (seconds) when the transfer finished.
    pub completed_at_unix: u64,
    /// Optional sanitized failure or cancellation reason.
    pub error_reason: Option<String>,
    /// Every file published by this transfer (empty for sends and single-file legacy records).
    #[serde(default)]
    pub files: Vec<HistoryFile>,
}

impl HistoryRecord {
    /// Published files with their expected digests; a record without an explicit list
    /// describes exactly one file at `dest_path`.
    #[must_use]
    pub fn file_entries(&self) -> Vec<HistoryFile> {
        if self.files.is_empty() {
            vec![HistoryFile {
                path: self.dest_path.clone(),
                size: self.total_bytes,
                blake3: self.root_hash,
            }]
        } else {
            self.files.clone()
        }
    }
}

/// One published file inside a transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryFile {
    /// Final path on disk (after collision renaming).
    pub path: PathBuf,
    /// Byte length.
    pub size: u64,
    /// BLAKE3 digest of the file contents.
    pub blake3: [u8; 32],
}

/// Cached BLAKE3 digest keyed by `(path, size, mtime_ns, inode)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HashCacheEntry {
    /// File length in bytes at the time of hashing.
    pub size: u64,
    /// File modification timestamp in nanoseconds since the Unix epoch.
    pub mtime_ns: i128,
    /// Filesystem inode identifier (or `0` where unavailable).
    pub inode: u64,
    /// Cached BLAKE3 digest of the file.
    pub blake3_hash: [u8; 32],
}

/// Optimistic compare-and-swap configuration entry (`F08`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigRecord {
    /// Monotonically increasing version starting at `1` on first write.
    pub version: u64,
    /// Serialized JSON payload for this configuration key.
    pub value_json: String,
}

/// Outcome summary produced by [`crate::ArcStore::reconcile_on_startup`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Transfers whose `dest_path` already existed with matching size and were promoted to history (`C14`).
    pub promoted: Vec<String>,
    /// Transfers whose `temp_path` vanished without `dest_path` and were removed as orphaned (`C13`).
    pub orphaned: Vec<String>,
    /// Transfers whose `temp_path` is still present and ready to resume.
    pub resumable: Vec<String>,
}

/// Stored contact entry pair `(identity_pub, serialized_contact_blob)`.
pub type ContactBlobEntry = ([u8; 32], Vec<u8>);

/// Persisted inbound pending offer stored across daemon restarts (§6.6, `v2` schema).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedPendingOffer {
    /// Random 128-bit offer identifier.
    pub offer_id: [u8; 16],
    /// Sender endpoint public key.
    pub from_endpoint: [u8; 32],
    /// Optional owning identity public key if sent by a paired contact.
    pub from_identity: Option<[u8; 32]>,
    /// BLAKE3 manifest root hash.
    pub root_hash: [u8; 32],
    /// Total file count.
    pub file_count: u64,
    /// Total payload size in bytes.
    pub total_bytes: u64,
    /// Up to 5 preview names.
    pub top_names: Vec<String>,
    /// Optional sender note.
    pub note: Option<String>,
    /// Offer state label (`"pending"`, `"queued"`, `"accepted"`, etc.).
    pub state: String,
    /// Creation timestamp (Unix seconds).
    pub created_at_unix: u64,
    /// Expiration timestamp (Unix seconds).
    pub expires_at_unix: u64,
}

/// Persisted outbound offer outbox record for offline-peer retries (`H01`, `v2` schema).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedOutboxOffer {
    /// Random 128-bit offer identifier.
    pub offer_id: [u8; 16],
    /// Recipient identity key (if targeted to a contact).
    pub to_identity: [u8; 32],
    /// Candidate recipient endpoint public keys.
    pub target_endpoints: Vec<[u8; 32]>,
    /// Source filesystem paths being offered.
    pub source_paths: Vec<PathBuf>,
    /// Prepared BLAKE3 root hash.
    pub root_hash: [u8; 32],
    /// Total file count.
    pub file_count: u64,
    /// Total payload bytes.
    pub total_bytes: u64,
    /// Top preview names (max 5).
    pub top_names: Vec<String>,
    /// Optional human note.
    pub note: Option<String>,
    /// Delivery retry attempt counter.
    pub attempts: u32,
    /// Next retry timestamp (Unix seconds).
    pub next_retry_unix: u64,
    /// Creation timestamp (Unix seconds).
    pub created_at_unix: u64,
    /// Expiration timestamp (Unix seconds, 24 h default TTL).
    pub expires_at_unix: u64,
}
