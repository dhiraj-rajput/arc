//! In-flight transfer deduplication guard and shared fetch metadata (`D09`, `F11`).

use std::path::PathBuf;
use std::sync::Mutex;

use arc_storage::{HistoryRecord, HistoryStatus};
use tokio::sync::watch;

use super::GetOutcome;
use super::tracked::{EngineState, TransferLifecycle};
use crate::error::CoreError;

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
