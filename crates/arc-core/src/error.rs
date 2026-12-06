//! Error types for `arc-core`.

use std::path::PathBuf;

use thiserror::Error;

/// Deterministic error type returned by `arc-core` state machines and [`crate::ArcEngine`].
#[derive(Debug, Error)]
pub enum CoreError {
    /// Wire protocol or ticket validation error.
    #[error(transparent)]
    Proto(#[from] arc_proto::ProtoError),

    /// Filesystem or display safety error.
    #[error(transparent)]
    Safety(#[from] arc_safety::SafetyError),

    /// Embedded `redb` persistence error.
    #[error(transparent)]
    Storage(#[from] arc_storage::StorageError),

    /// Invalid state machine transition attempted.
    #[error("invalid transition for offer {offer_id}: {from} -> {to}")]
    InvalidStateTransition {
        /// Hex-encoded offer identifier.
        offer_id: String,
        /// Current state label.
        from: &'static str,
        /// Requested target state label.
        to: &'static str,
    },

    /// Offer ID does not exist in the local store.
    #[error("unknown offer {offer_id}")]
    OfferNotFound {
        /// Hex-encoded offer identifier.
        offer_id: String,
    },

    /// Offer has already expired relative to the clock.
    #[error("offer {offer_id} has expired")]
    OfferExpired {
        /// Hex-encoded offer identifier.
        offer_id: String,
    },

    /// Duplicate offer rejected during deduplication.
    #[error("duplicate offer {offer_id}")]
    DuplicateOffer {
        /// Hex-encoded offer identifier.
        offer_id: String,
    },

    /// Peer repeated a previously declined offer within the cooldown window.
    #[error("offer from peer {peer} dropped during decline cooldown")]
    DeclinedCooldown {
        /// Hex-encoded peer endpoint identifier.
        peer: String,
    },

    /// No source paths were provided to send.
    #[error("send requires at least one path")]
    EmptyPaths,

    /// Peer endpoint ID string was malformed.
    #[error("invalid endpoint id: {0}")]
    InvalidEndpointId(String),

    /// Insufficient disk space on destination volume.
    #[error("insufficient disk space: required {required} bytes, available {available} bytes")]
    InsufficientSpace {
        /// Required payload size.
        required: u64,
        /// Available bytes reported by `Fs`.
        available: u64,
    },

    /// Content hash after transfer did not match expected root hash.
    #[error("integrity hash mismatch: expected {expected}, got {actual}")]
    IntegrityMismatch {
        /// Expected BLAKE3 root hash hex.
        expected: String,
        /// Actual BLAKE3 root hash hex.
        actual: String,
    },

    /// Received byte count did not match expected total.
    #[error("received size mismatch: expected {expected} bytes, got {actual} bytes")]
    SizeMismatch {
        /// Expected total bytes.
        expected: u64,
        /// Actual received bytes.
        actual: u64,
    },

    /// Transport control-plane failure.
    #[error("transport error: {0}")]
    Transport(String),

    /// The offer is staged and ready, but the peer could not be reached.
    #[error("offer could not be delivered: {reason}")]
    Undelivered {
        /// The staged offer, ready to be delivered later.
        offer: Box<arc_proto::OfferSummary>,
        /// Why delivery failed.
        reason: String,
    },

    /// Data-plane transfer failure.
    #[error("data plane error: {0}")]
    DataPlane(String),

    /// Offer was declined by the receiver.
    #[error("offer declined: {reason}")]
    Declined {
        /// Sanitized decline reason.
        reason: String,
    },

    /// Offer or transfer was cancelled.
    #[error("transfer cancelled")]
    Cancelled,

    /// Transfer ID does not exist in active or resumable state.
    #[error("transfer not found: {transfer_id}")]
    TransferNotFound {
        /// Hex-encoded transfer identifier.
        transfer_id: String,
    },

    /// Transfer was already cancelled.
    #[error("transfer already cancelled: {transfer_id}")]
    AlreadyCancelled {
        /// Hex-encoded transfer identifier.
        transfer_id: String,
    },

    /// Source file modified or deleted before transfer resume/completion (`D13`).
    #[error("source file drifted: {}", path.display())]
    SourceDrift {
        /// Path of the drifted source file.
        path: PathBuf,
    },
}
