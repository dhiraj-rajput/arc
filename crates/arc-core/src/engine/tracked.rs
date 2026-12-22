//! In-memory transfer tracking and engine state container.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use arc_safety::FileFingerprint;
use rand::TryRng as _;
use rand::rngs::SysRng;
use tokio::sync::{Notify, watch};

use super::in_flight::InFlightOutcome;
use crate::state::PendingOfferStore;
use crate::telemetry::{RateEstimator, TransferSnapshot};
use crate::traits::{OfferId, RootHash};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TransferLifecycle {
    Queued,
    Active,
    Paused,
    Verifying,
    Completed,
    Cancelled,
    Failed,
}

impl TransferLifecycle {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Active => "transferring",
            Self::Paused => "paused",
            Self::Verifying => "verifying",
            Self::Completed => "complete",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    pub(super) const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }
}

#[derive(Debug)]
pub(super) struct TrackedTransfer {
    pub(super) transfer_id: String,
    pub(super) total_bytes: u64,
    /// Number of files in a share served from this node; 1 otherwise.
    pub(super) file_count: u64,
    /// Content this node serves to a peer rather than downloads.
    pub(super) outbound: bool,
    /// BLAKE3 root hash of the share (used for revoking outbound shares on cancel).
    pub(super) root_hash: Option<RootHash>,
    pub(super) bytes_transferred: u64,
    pub(super) state: TransferLifecycle,
    pub(super) paused: bool,
    pub(super) cancelled: bool,
    /// Primary source path (for outbound history records).
    pub(super) source_path: Option<PathBuf>,
    /// File-level snapshots verified on resume to detect source drift (`D13`).
    pub(super) source_files: Vec<(PathBuf, FileFingerprint)>,
    pub(super) estimator: RateEstimator,
    pub(super) notify: Arc<Notify>,
}

impl TrackedTransfer {
    pub(super) fn new(transfer_id: String, total_bytes: u64, now_unix: u64) -> Self {
        Self {
            transfer_id,
            total_bytes,
            file_count: 1,
            outbound: false,
            root_hash: None,
            bytes_transferred: 0,
            state: TransferLifecycle::Active,
            paused: false,
            cancelled: false,
            source_path: None,
            source_files: Vec::new(),
            estimator: RateEstimator::with_start_ms(now_unix.saturating_mul(1000)),
            notify: Arc::new(Notify::new()),
        }
    }

    /// Cancels the transfer and wakes anything waiting on it. No-op once finished.
    pub(super) fn mark_cancelled(&mut self) {
        if self.state.is_terminal() {
            return;
        }
        self.cancelled = true;
        self.paused = false;
        self.state = TransferLifecycle::Cancelled;
        self.notify.notify_waiters();
    }

    pub(super) fn snapshot(&self) -> TransferSnapshot {
        self.estimator.snapshot(
            &self.transfer_id,
            self.state.label(),
            self.bytes_transferred,
            self.total_bytes,
            0,
        )
    }
}

#[derive(Debug, Default)]
pub(super) struct EngineState {
    pub(super) offers: PendingOfferStore,
    pub(super) transfers: HashMap<String, TrackedTransfer>,
    pub(super) in_flight: HashMap<String, watch::Receiver<Option<InFlightOutcome>>>,
    pub(super) lan_only_offers: HashMap<OfferId, bool>,
    pub(super) next_seq: u64,
}

impl EngineState {
    /// Generates a random 128-bit offer ID (collision-free across daemon restarts).
    pub(super) fn alloc_offer_id(&mut self, now_unix: u64, root_hash: &[u8; 32]) -> OfferId {
        for _ in 0..8 {
            self.next_seq = self.next_seq.wrapping_add(1);
            let mut id = [0u8; 16];
            if SysRng.try_fill_bytes(&mut id).is_err() {
                id[..8].copy_from_slice(&now_unix.to_be_bytes());
                let seq_bytes = self.next_seq.to_be_bytes();
                for (idx, dst) in id[8..16].iter_mut().enumerate() {
                    let r = root_hash.get(idx).copied().unwrap_or(0);
                    let s = seq_bytes.get(idx).copied().unwrap_or(0);
                    *dst = s ^ r;
                }
            }
            if !self.offers.contains(&id) {
                return id;
            }
        }
        // Fallback after retries: mix sequence into random bytes.
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&now_unix.to_be_bytes());
        id[8..16].copy_from_slice(&self.next_seq.to_be_bytes());
        id
    }
}
