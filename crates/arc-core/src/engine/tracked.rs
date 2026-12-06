//! Bookkeeping for running transfers and for callers that share one fetch.

use super::GetOutcome;
use crate::error::CoreError;
use crate::state::PendingOfferStore;
use crate::telemetry::{RateEstimator, TransferSnapshot};
use crate::traits::OfferId;
use arc_safety::FileFingerprint;
use arc_storage::{HistoryRecord, HistoryStatus};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, watch};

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
    pub(super) bytes_transferred: u64,
    pub(super) state: TransferLifecycle,
    pub(super) paused: bool,
    pub(super) cancelled: bool,
    pub(super) source_path: Option<PathBuf>,
    pub(super) source_fingerprint: Option<FileFingerprint>,
    pub(super) estimator: RateEstimator,
    pub(super) route: Option<String>,
    pub(super) rtt_ms: Option<u32>,
    pub(super) chunks_verified: u64,
    pub(super) notify: Arc<Notify>,
}

impl TrackedTransfer {
    pub(super) fn new(transfer_id: String, total_bytes: u64, now_unix: u64) -> Self {
        Self {
            transfer_id,
            total_bytes,
            file_count: 1,
            outbound: false,
            bytes_transferred: 0,
            state: TransferLifecycle::Active,
            paused: false,
            cancelled: false,
            source_path: None,
            source_fingerprint: None,
            estimator: RateEstimator::with_start_ms(now_unix.saturating_mul(1000)),
            route: None,
            rtt_ms: None,
            chunks_verified: 0,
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
        let mut snap = self.estimator.snapshot(
            &self.transfer_id,
            self.state.label(),
            self.bytes_transferred,
            self.total_bytes,
            self.chunks_verified,
        );
        snap.route.clone_from(&self.route);
        snap.rtt_ms = self.rtt_ms;
        snap
    }
}

#[derive(Debug, Clone)]
pub(super) enum InFlightError {
    Cancelled,
    IntegrityMismatch { expected: String, actual: String },
    SizeMismatch { expected: u64, actual: u64 },
    InsufficientSpace { required: u64, available: u64 },
    DataPlane(String),
    Transport(String),
    Other(String),
}

impl InFlightError {
    pub(super) fn from_core(err: &CoreError) -> Self {
        match err {
            CoreError::Cancelled => Self::Cancelled,
            CoreError::IntegrityMismatch { expected, actual } => Self::IntegrityMismatch {
                expected: expected.clone(),
                actual: actual.clone(),
            },
            CoreError::SizeMismatch { expected, actual } => Self::SizeMismatch {
                expected: *expected,
                actual: *actual,
            },
            CoreError::InsufficientSpace {
                required,
                available,
            } => Self::InsufficientSpace {
                required: *required,
                available: *available,
            },
            CoreError::DataPlane(msg) => Self::DataPlane(msg.clone()),
            CoreError::Transport(msg) => Self::Transport(msg.clone()),
            other => Self::Other(other.to_string()),
        }
    }

    pub(super) fn into_core(self) -> CoreError {
        match self {
            Self::Cancelled => CoreError::Cancelled,
            Self::IntegrityMismatch { expected, actual } => {
                CoreError::IntegrityMismatch { expected, actual }
            }
            Self::SizeMismatch { expected, actual } => CoreError::SizeMismatch { expected, actual },
            Self::InsufficientSpace {
                required,
                available,
            } => CoreError::InsufficientSpace {
                required,
                available,
            },
            Self::DataPlane(msg) | Self::Other(msg) => CoreError::DataPlane(msg),
            Self::Transport(msg) => CoreError::Transport(msg),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum InFlightOutcome {
    Ok(GetOutcome),
    Err(InFlightError),
}

pub(super) struct FetchMeta {
    pub(super) transfer_id: String,
    pub(super) expected_hash: [u8; 32],
    pub(super) expected_bytes: u64,
    pub(super) peer_hex: String,
    pub(super) file_name: String,
    pub(super) intended_dest: PathBuf,
    pub(super) rel_path: PathBuf,
}

impl FetchMeta {
    pub(super) fn history_record(
        &self,
        dest_path: PathBuf,
        total_bytes: u64,
        root_hash: [u8; 32],
        status: HistoryStatus,
        completed_at_unix: u64,
        error_reason: Option<String>,
    ) -> HistoryRecord {
        HistoryRecord {
            transfer_id: self.transfer_id.clone(),
            peer_id: self.peer_hex.clone(),
            file_name: self.file_name.clone(),
            dest_path,
            total_bytes,
            root_hash,
            status,
            completed_at_unix,
            error_reason,
            files: Vec::new(),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct EngineState {
    pub(super) offers: PendingOfferStore,
    pub(super) transfers: HashMap<String, TrackedTransfer>,
    pub(super) in_flight: HashMap<String, watch::Receiver<Option<InFlightOutcome>>>,
    pub(super) next_seq: u64,
}

impl EngineState {
    pub(super) fn alloc_offer_id(&mut self, now_unix: u64, root_hash: &[u8; 32]) -> OfferId {
        self.next_seq = self.next_seq.wrapping_add(1);
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&now_unix.to_be_bytes());
        let seq_bytes = self.next_seq.to_be_bytes();
        for (idx, dst) in id[8..16].iter_mut().enumerate() {
            let r = root_hash.get(idx).copied().unwrap_or(0);
            let s = seq_bytes.get(idx).copied().unwrap_or(0);
            *dst = s ^ r;
        }
        id
    }
}

pub(super) struct InFlightGuard<'a> {
    pub(super) state: &'a Mutex<EngineState>,
    pub(super) transfer_id: String,
    pub(super) tx: Option<watch::Sender<Option<InFlightOutcome>>>,
    pub(super) completed: bool,
}

impl InFlightGuard<'_> {
    pub(super) fn finish(mut self, outcome: InFlightOutcome) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.in_flight.remove(&self.transfer_id);
        drop(guard);
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(outcome));
        }
        self.completed = true;
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.in_flight.remove(&self.transfer_id);
        if let Some(entry) = guard.transfers.get_mut(&self.transfer_id)
            && !entry.state.is_terminal()
        {
            entry.state = TransferLifecycle::Failed;
            entry.notify.notify_waiters();
        }
    }
}

pub(super) async fn await_in_flight(
    mut rx: watch::Receiver<Option<InFlightOutcome>>,
) -> Result<GetOutcome, CoreError> {
    let outcome = rx
        .wait_for(Option::is_some)
        .await
        .map_err(|_| CoreError::DataPlane("in-flight transfer aborted".to_owned()))?
        .clone();
    match outcome {
        Some(InFlightOutcome::Ok(ok)) => Ok(ok),
        Some(InFlightOutcome::Err(err)) => Err(err.into_core()),
        None => Err(CoreError::DataPlane(
            "in-flight transfer finished without outcome".to_owned(),
        )),
    }
}
