//! Values the engine returns to its callers.

use crate::traits::OfferId;
use std::path::PathBuf;

/// High-level send outcome matching the daemon IPC contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcomeState {
    /// Payload transfer finished synchronously.
    Completed,
    /// Ticket generated or offer queued/delivered for peer download.
    Queued,
    /// Remote peer declined the offer.
    Declined,
}

/// Result returned by [`ArcEngine::send`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendOutcome {
    /// Unique transfer/offer identifier in hex.
    pub transfer_id: String,
    /// Encoded `arc1_<hex>` share ticket when sending without a target peer.
    pub ticket: Option<String>,
    /// Resulting send state.
    pub state: SendOutcomeState,
}

/// Result returned by [`ArcEngine::get_by_ticket`] and [`ArcEngine::accept_offer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GetOutcome {
    /// Transfer identifier in hex.
    pub transfer_id: String,
    /// Destination directory where files were published.
    pub out_dir: PathBuf,
    /// Number of files received.
    pub files_received: u64,
    /// Total bytes received and verified.
    pub bytes_received: u64,
}

/// Result returned by [`ArcEngine::receive_offer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferAction {
    /// Offer entered the pending queue and notified listeners.
    Pending(OfferId),
    /// Offer was silently ignored due to deduplication or decline cooldown.
    IgnoredDuplicate,
}

/// Result returned by [`ArcEngine::verify_received_file`] (`arc verify`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyOutcome {
    /// File path verified on disk.
    pub path: PathBuf,
    /// `true` when the file matches the recorded history entry and passes BLAKE3 verification.
    pub ok: bool,
    /// Expected hex-encoded BLAKE3 digest from history (empty if no history entry matched).
    pub expected_hash: String,
    /// Actual hex-encoded BLAKE3 digest computed from the file on disk.
    pub actual_hash: String,
    /// File length in bytes.
    pub bytes: u64,
    /// Human-readable verification summary.
    pub message: String,
}
