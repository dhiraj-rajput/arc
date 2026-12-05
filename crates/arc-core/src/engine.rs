//! `ArcEngine` coordinating state transitions, `arc-proto`, `arc-safety`, `arc-storage`, `Transport`, `DataPlane`, `Clock`, `Fs`, and `EventSink`.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use arc_proto::{
    MAX_NOTE_BYTES, MAX_TOP_NAMES, OfferReplyKind, OfferSummary, Ticket, WireMessage,
    check_protocol_version,
};
use arc_safety::{
    FileFingerprint, ScannedFile, copy_or_reflink, resolve_collision, sanitize_component,
    sanitize_display, sanitize_rel_path, snapshot_file, verify_unchanged,
};
use arc_storage::{ArcStore, HistoryRecord, HistoryStatus};
use tokio::sync::{Notify, watch};

use crate::error::CoreError;
use crate::state::{
    DEFAULT_OFFER_TTL_SECS, InboundInsertOutcome, OfferRecord, OfferState, PendingOfferStore,
    encode_hex,
};
use crate::telemetry::{RateEstimator, TransferSnapshot};
use crate::traits::{
    Clock, CoreEvent, DataPlane, EndpointId, EventSink, FetchResult, Fs, OfferId, ProbeCheck,
    RootHash, Transport,
};

/// Maximum display width applied to remote untrusted strings in events/logs.
pub const DISPLAY_WIDTH_CAP: usize = 128;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransferLifecycle {
    Queued,
    Active,
    Paused,
    Verifying,
    Completed,
    Cancelled,
    Failed,
}

impl TransferLifecycle {
    const fn label(self) -> &'static str {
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

    const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }
}

#[derive(Debug)]
struct TrackedTransfer {
    transfer_id: String,
    total_bytes: u64,
    bytes_transferred: u64,
    state: TransferLifecycle,
    paused: bool,
    cancelled: bool,
    source_path: Option<PathBuf>,
    source_fingerprint: Option<FileFingerprint>,
    estimator: RateEstimator,
    route: Option<String>,
    rtt_ms: Option<u32>,
    chunks_verified: u64,
    notify: Arc<Notify>,
}

impl TrackedTransfer {
    fn new(transfer_id: String, total_bytes: u64, now_unix: u64) -> Self {
        Self {
            transfer_id,
            total_bytes,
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

    fn snapshot(&self) -> TransferSnapshot {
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
enum InFlightError {
    Cancelled,
    IntegrityMismatch { expected: String, actual: String },
    SizeMismatch { expected: u64, actual: u64 },
    InsufficientSpace { required: u64, available: u64 },
    DataPlane(String),
    Transport(String),
    Other(String),
}

impl InFlightError {
    fn from_core(err: &CoreError) -> Self {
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

    fn into_core(self) -> CoreError {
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
enum InFlightOutcome {
    Ok(GetOutcome),
    Err(InFlightError),
}

struct FetchMeta {
    transfer_id: String,
    expected_hash: [u8; 32],
    expected_bytes: u64,
    peer_hex: String,
    file_name: String,
    intended_dest: PathBuf,
    rel_path: PathBuf,
}

impl FetchMeta {
    fn history_record(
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
        }
    }
}

#[derive(Debug, Default)]
struct EngineState {
    offers: PendingOfferStore,
    transfers: HashMap<String, TrackedTransfer>,
    in_flight: HashMap<String, watch::Receiver<Option<InFlightOutcome>>>,
    next_seq: u64,
}

impl EngineState {
    fn alloc_offer_id(&mut self, now_unix: u64, root_hash: &[u8; 32]) -> OfferId {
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

struct InFlightGuard<'a> {
    state: &'a Mutex<EngineState>,
    transfer_id: String,
    tx: Option<watch::Sender<Option<InFlightOutcome>>>,
    completed: bool,
}

impl InFlightGuard<'_> {
    fn finish(mut self, outcome: InFlightOutcome) {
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

/// Pure, `iroh`-free transfer and offer coordinator.
#[derive(Debug)]
pub struct ArcEngine<T, D, C, F, E> {
    transport: T,
    data_plane: D,
    clock: C,
    fs: F,
    events: E,
    store: Option<Arc<ArcStore>>,
    state: Mutex<EngineState>,
}

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Constructs a new [`ArcEngine`] from its injected dependencies.
    #[must_use]
    pub fn new(transport: T, data_plane: D, clock: C, fs: F, events: E) -> Self {
        Self {
            transport,
            data_plane,
            clock,
            fs,
            events,
            store: None,
            state: Mutex::new(EngineState::default()),
        }
    }

    /// Attaches an optional [`ArcStore`] for persistent resume state, history, and verification.
    #[must_use]
    pub fn with_store(mut self, store: Arc<ArcStore>) -> Self {
        self.store = Some(store);
        self
    }

    /// Returns the attached [`ArcStore`], if any.
    #[must_use]
    pub const fn store(&self) -> Option<&Arc<ArcStore>> {
        self.store.as_ref()
    }

    /// Returns a reference to the underlying [`Transport`].
    #[must_use]
    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// Returns a reference to the underlying [`DataPlane`].
    #[must_use]
    pub const fn data_plane(&self) -> &D {
        &self.data_plane
    }

    /// Returns a reference to the underlying [`Clock`].
    #[must_use]
    pub const fn clock(&self) -> &C {
        &self.clock
    }

    /// Returns a reference to the underlying [`Fs`].
    #[must_use]
    pub const fn fs(&self) -> &F {
        &self.fs
    }

    /// Returns a reference to the underlying [`EventSink`].
    #[must_use]
    pub const fn events(&self) -> &E {
        &self.events
    }

    /// Returns the local endpoint ID reported by [`Transport::endpoint_id`].
    #[must_use]
    pub fn endpoint_id(&self) -> EndpointId {
        self.transport.endpoint_id()
    }

    /// Runs transport-level diagnostics for `arc doctor`.
    pub async fn doctor(&self) -> Result<Vec<ProbeCheck>, CoreError> {
        self.transport.doctor_probe().await
    }

    /// Returns a snapshot of currently pending inbound offers.
    #[must_use]
    pub fn pending_offers(&self) -> Vec<OfferRecord> {
        let guard = self.lock_state();
        guard.offers.pending_offers()
    }

    /// Returns the tracked state of `offer_id`, if present.
    #[must_use]
    pub fn offer_state(&self, offer_id: &OfferId) -> Option<OfferState> {
        let guard = self.lock_state();
        guard.offers.get(offer_id).map(|r| r.state.clone())
    }

    /// Returns the current [`TransferSnapshot`] for `transfer_id`, if tracked.
    #[must_use]
    pub fn transfer_snapshot(&self, transfer_id: &str) -> Option<TransferSnapshot> {
        let guard = self.lock_state();
        guard
            .transfers
            .get(transfer_id)
            .map(TrackedTransfer::snapshot)
    }

    /// Records the on-disk source file fingerprint for `transfer_id` so resume can reject drift (`D13`).
    pub fn register_transfer_source(
        &self,
        transfer_id: &str,
        source_path: PathBuf,
    ) -> Result<(), CoreError> {
        let fp = match snapshot_file(&source_path) {
            Ok(fp) => fp,
            Err(
                arc_safety::SafetyError::SourceChanged { path }
                | arc_safety::SafetyError::SourceDeleted { path },
            ) => return Err(CoreError::SourceDrift { path }),
            Err(other) => return Err(CoreError::Safety(other)),
        };
        let mut guard = self.lock_state();
        let entry =
            guard
                .transfers
                .get_mut(transfer_id)
                .ok_or_else(|| CoreError::TransferNotFound {
                    transfer_id: transfer_id.to_owned(),
                })?;
        entry.source_path = Some(source_path);
        entry.source_fingerprint = Some(fp);
        Ok(())
    }

    /// Pauses an active transfer (`D12`), persisting paused state when [`ArcStore`] is attached.
    pub fn pause_transfer(&self, transfer_id: &str) -> Result<TransferSnapshot, CoreError> {
        let now = self.clock.now_unix();
        let snap = {
            let mut guard = self.lock_state();
            if let Some(entry) = guard.transfers.get_mut(transfer_id) {
                if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                    return Err(CoreError::AlreadyCancelled {
                        transfer_id: transfer_id.to_owned(),
                    });
                }
                if entry.state.is_terminal() {
                    return Err(CoreError::InvalidStateTransition {
                        offer_id: transfer_id.to_owned(),
                        from: entry.state.label(),
                        to: TransferLifecycle::Paused.label(),
                    });
                }
                entry.paused = true;
                entry.state = TransferLifecycle::Paused;
                entry.notify.notify_waiters();
                entry.snapshot()
            } else {
                drop(guard);
                let Some(store) = &self.store else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let Some(rec) = store.get_resume(transfer_id)? else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let mut tracked = TrackedTransfer::new(rec.transfer_id, rec.total_bytes, now);
                tracked.paused = true;
                tracked.state = TransferLifecycle::Paused;
                let snap = tracked.snapshot();
                let mut guard = self.lock_state();
                guard.transfers.insert(transfer_id.to_owned(), tracked);
                snap
            }
        };

        if let Some(store) = &self.store {
            let _ = store.set_paused(transfer_id, true, now)?;
        }

        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.to_owned(),
            state: TransferLifecycle::Paused.label(),
            bytes_transferred: snap.bytes_transferred,
            total_bytes: snap.total_bytes,
        });

        Ok(snap)
    }

    /// Resumes a paused transfer (`D12`), rejecting resume if the source file drifted (`D13`).
    pub fn resume_transfer(&self, transfer_id: &str) -> Result<TransferSnapshot, CoreError> {
        let now = self.clock.now_unix();
        let source_info = {
            let guard = self.lock_state();
            if let Some(entry) = guard.transfers.get(transfer_id) {
                if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                    return Err(CoreError::AlreadyCancelled {
                        transfer_id: transfer_id.to_owned(),
                    });
                }
                if entry.state.is_terminal() {
                    return Err(CoreError::InvalidStateTransition {
                        offer_id: transfer_id.to_owned(),
                        from: entry.state.label(),
                        to: TransferLifecycle::Active.label(),
                    });
                }
                entry
                    .source_path
                    .as_ref()
                    .and_then(|p| entry.source_fingerprint.map(|fp| (p.clone(), fp)))
            } else {
                drop(guard);
                let Some(store) = &self.store else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let Some(rec) = store.get_resume(transfer_id)? else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let tracked = TrackedTransfer::new(rec.transfer_id, rec.total_bytes, now);
                let mut guard = self.lock_state();
                guard.transfers.insert(transfer_id.to_owned(), tracked);
                None
            }
        };

        if let Some((src_path, fp)) = source_info {
            match verify_unchanged(&src_path, &fp) {
                Ok(()) => {}
                Err(
                    arc_safety::SafetyError::SourceChanged { path }
                    | arc_safety::SafetyError::SourceDeleted { path },
                ) => return Err(CoreError::SourceDrift { path }),
                Err(other) => return Err(CoreError::Safety(other)),
            }
        }

        if let Some(store) = &self.store {
            let _ = store.set_paused(transfer_id, false, now)?;
        }

        let snap = {
            let mut guard = self.lock_state();
            let entry = guard.transfers.get_mut(transfer_id).ok_or_else(|| {
                CoreError::TransferNotFound {
                    transfer_id: transfer_id.to_owned(),
                }
            })?;
            if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                return Err(CoreError::AlreadyCancelled {
                    transfer_id: transfer_id.to_owned(),
                });
            }
            entry.paused = false;
            entry.state = TransferLifecycle::Active;
            entry.notify.notify_waiters();
            entry.snapshot()
        };

        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.to_owned(),
            state: TransferLifecycle::Active.label(),
            bytes_transferred: snap.bytes_transferred,
            total_bytes: snap.total_bytes,
        });

        Ok(snap)
    }

    /// Atomically cancels an active, paused, or verifying transfer (`D10`–`D11`).
    pub fn cancel_transfer(&self, transfer_id: &str) -> Result<TransferSnapshot, CoreError> {
        let snap = {
            let mut guard = self.lock_state();
            let entry = guard.transfers.get_mut(transfer_id).ok_or_else(|| {
                CoreError::TransferNotFound {
                    transfer_id: transfer_id.to_owned(),
                }
            })?;
            if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                return Err(CoreError::AlreadyCancelled {
                    transfer_id: transfer_id.to_owned(),
                });
            }
            if entry.state.is_terminal() {
                return Err(CoreError::InvalidStateTransition {
                    offer_id: transfer_id.to_owned(),
                    from: entry.state.label(),
                    to: TransferLifecycle::Cancelled.label(),
                });
            }
            entry.cancelled = true;
            entry.paused = false;
            entry.state = TransferLifecycle::Cancelled;
            entry.notify.notify_waiters();
            entry.snapshot()
        };

        if let Some(store) = &self.store {
            let _ = store.remove_resume(transfer_id);
        }

        self.events.emit(CoreEvent::TransferFailed {
            transfer_id: transfer_id.to_owned(),
            reason: "transfer cancelled".to_owned(),
        });

        Ok(snap)
    }

    /// Checks whether a completed local file with `root_hash` already exists in history and
    /// copies/reflinks it into `out_dir` without network I/O (`D18`).
    pub fn check_local_dedup(
        &self,
        root_hash: RootHash,
        out_dir: &Path,
    ) -> Result<Option<PathBuf>, CoreError> {
        let Some(store) = &self.store else {
            return Ok(None);
        };

        let matches = store.find_history_by_hash(root_hash)?;
        for rec in matches {
            if rec.status != HistoryStatus::Completed {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&rec.dest_path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() != rec.total_bytes {
                continue;
            }
            let Ok((actual_hash, _)) = hash_file_blake3(&rec.dest_path) else {
                continue;
            };
            if actual_hash != root_hash {
                continue;
            }

            std::fs::create_dir_all(out_dir).map_err(arc_safety::SafetyError::from)?;
            let safe_rel = sanitize_rel_path(&rec.file_name)
                .unwrap_or_else(|_| PathBuf::from(sanitize_component(&rec.file_name)));
            let chosen_rel = resolve_collision(|rel| out_dir.join(rel).exists(), &safe_rel);
            let dest_path = out_dir.join(chosen_rel);
            if let Some(parent) = dest_path.parent() {
                std::fs::create_dir_all(parent).map_err(arc_safety::SafetyError::from)?;
            }
            copy_or_reflink(&rec.dest_path, &dest_path)?;
            return Ok(Some(dest_path));
        }

        Ok(None)
    }

    /// Verifies a previously received file against recorded history using BLAKE3 (`arc verify`).
    pub fn verify_received_file(&self, path: &Path) -> Result<VerifyOutcome, CoreError> {
        let store = self
            .store
            .as_ref()
            .ok_or_else(|| CoreError::DataPlane("persistent store is not attached".to_owned()))?;

        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(CoreError::Safety(arc_safety::SafetyError::PathNotFound {
                    path: path.to_path_buf(),
                }));
            }
            Err(err) => return Err(CoreError::Safety(arc_safety::SafetyError::from(err))),
        };
        if meta.file_type().is_symlink() {
            return Err(CoreError::Safety(
                arc_safety::SafetyError::SymlinkAtDestination {
                    path: path.to_path_buf(),
                },
            ));
        }
        if !meta.is_file() {
            return Err(CoreError::Safety(arc_safety::SafetyError::InvalidPath(
                format!("target is not a regular file: {}", path.display()),
            )));
        }

        let (actual_hash, bytes) = hash_file_blake3(path)?;
        let actual_hex = encode_hex(&actual_hash);

        let mut records = store.find_history_by_path(path)?;
        if records.is_empty()
            && let Ok(canon) = std::fs::canonicalize(path)
        {
            records = store.find_history_by_path(&canon)?;
        }

        let Some(rec) = records
            .into_iter()
            .find(|r| r.status == HistoryStatus::Completed)
        else {
            return Ok(VerifyOutcome {
                path: path.to_path_buf(),
                ok: false,
                expected_hash: String::new(),
                actual_hash: actual_hex,
                bytes,
                message: format!(
                    "no completed transfer history found for {}",
                    sanitize_display(&path.to_string_lossy(), DISPLAY_WIDTH_CAP)
                ),
            });
        };

        let expected_hex = encode_hex(&rec.root_hash);
        let ok = actual_hash == rec.root_hash && bytes == rec.total_bytes;
        let message = if ok {
            "BLAKE3 checksum verified".to_owned()
        } else if bytes != rec.total_bytes {
            format!(
                "integrity check failed: size mismatch (expected {} bytes, got {} bytes)",
                rec.total_bytes, bytes
            )
        } else {
            "integrity check failed: BLAKE3 hash mismatch (file modified or corrupted)".to_owned()
        };

        Ok(VerifyOutcome {
            path: path.to_path_buf(),
            ok,
            expected_hash: expected_hex,
            actual_hash: actual_hex,
            bytes,
            message,
        })
    }

    /// Returns up to `limit` transfer history entries newest-first (`arc history`).
    pub fn list_history(&self, limit: usize) -> Result<Vec<HistoryRecord>, CoreError> {
        let Some(store) = &self.store else {
            return Ok(Vec::new());
        };
        Ok(store.list_history(limit)?)
    }

    /// Sweeps expired offers and emits `OfferStateChanged` events for each.
    pub fn sweep_expired(&self) -> Vec<OfferId> {
        let now = self.clock.now_unix();
        let expired = {
            let mut guard = self.lock_state();
            guard.offers.sweep_expired(now)
        };
        for id in &expired {
            self.events.emit(CoreEvent::OfferStateChanged {
                offer_id: *id,
                state: OfferState::Expired.label(),
                reason: Some("offer expired".to_owned()),
            });
        }
        expired
    }

    /// Looks up a single tracked offer record by `offer_id`.
    #[must_use]
    pub fn get_offer(&self, offer_id: &OfferId) -> Option<OfferRecord> {
        let guard = self.lock_state();
        guard.offers.get(offer_id).cloned()
    }

    /// Immediately cancels all non-terminal offers and active transfers belonging to any revoked
    /// endpoint in `peer_endpoints` (`F05`, `G10`). Returns cancelled offer IDs.
    pub fn revoke_peer_abort_active(&self, peer_endpoints: &[EndpointId]) -> Vec<OfferId> {
        let now = self.clock.now_unix();
        let cancelled = {
            let mut guard = self.lock_state();
            let matching_offers = guard.offers.non_terminal_offers_for_peers(peer_endpoints);

            let mut aborted = Vec::new();
            for oid in matching_offers {
                if guard
                    .offers
                    .transition(&oid, OfferState::Cancelled, now)
                    .is_ok()
                {
                    let tid = encode_hex(&oid);
                    if let Some(entry) = guard.transfers.get_mut(&tid)
                        && !entry.state.is_terminal()
                    {
                        entry.cancelled = true;
                        entry.paused = false;
                        entry.state = TransferLifecycle::Cancelled;
                        entry.notify.notify_waiters();
                    }
                    aborted.push(oid);
                }
            }
            aborted
        };

        for oid in &cancelled {
            self.events.emit(CoreEvent::OfferStateChanged {
                offer_id: *oid,
                state: OfferState::Cancelled.label(),
                reason: Some("contact or device revoked".to_owned()),
            });
        }
        cancelled
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, EngineState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn transition_offer(
        &self,
        offer_id: &OfferId,
        next: OfferState,
    ) -> Result<OfferRecord, CoreError> {
        let now = self.clock.now_unix();
        let mut guard = self.lock_state();
        guard.offers.transition(offer_id, next, now)
    }

    fn fail_offer(&self, offer_id: &OfferId, reason: &str) {
        let safe_reason = sanitize_display(reason, DISPLAY_WIDTH_CAP);
        let _ = self.transition_offer(
            offer_id,
            OfferState::Failed {
                reason: safe_reason.clone(),
            },
        );
        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id: *offer_id,
            state: "failed",
            reason: Some(safe_reason),
        });
    }

    async fn wait_if_paused(&self, transfer_id: &str) -> Result<(), CoreError> {
        loop {
            let notify = {
                let guard = self.lock_state();
                let Some(entry) = guard.transfers.get(transfer_id) else {
                    return Ok(());
                };
                if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                    return Err(CoreError::Cancelled);
                }
                if !entry.paused {
                    return Ok(());
                }
                Arc::clone(&entry.notify)
            };
            notify.notified().await;
        }
    }

    fn enter_verifying(&self, transfer_id: &str, bytes_transferred: u64) -> Result<(), CoreError> {
        let now_ms = self.clock.now_unix().saturating_mul(1000);
        let mut guard = self.lock_state();
        if let Some(entry) = guard.transfers.get_mut(transfer_id) {
            if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                return Err(CoreError::Cancelled);
            }
            entry.state = TransferLifecycle::Verifying;
            entry.bytes_transferred = bytes_transferred;
            entry
                .estimator
                .record(bytes_transferred, entry.total_bytes, now_ms);
        }
        Ok(())
    }

    fn commit_transfer(&self, transfer_id: &str, bytes_received: u64) -> Result<(), CoreError> {
        let now_ms = self.clock.now_unix().saturating_mul(1000);
        let mut guard = self.lock_state();
        if let Some(entry) = guard.transfers.get_mut(transfer_id) {
            if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                return Err(CoreError::Cancelled);
            }
            entry.state = TransferLifecycle::Completed;
            entry.bytes_transferred = bytes_received;
            entry
                .estimator
                .record(bytes_received, entry.total_bytes, now_ms);
        }
        Ok(())
    }

    fn fail_transfer_state(&self, transfer_id: &str) {
        let mut guard = self.lock_state();
        if let Some(entry) = guard.transfers.get_mut(transfer_id)
            && !entry.state.is_terminal()
        {
            entry.state = TransferLifecycle::Failed;
            entry.notify.notify_waiters();
        }
    }

    fn append_history_if_store(
        &self,
        record: &HistoryRecord,
        fatal_on_err: bool,
    ) -> Result<(), CoreError> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let now = self.clock.now_unix();
        match store.append_history(record, now) {
            Err(err) if fatal_on_err => Err(CoreError::Storage(err)),
            Ok(()) | Err(_) => Ok(()),
        }
    }

    /// Scans `paths`, stages them on `DataPlane`, and either generates a share [`Ticket`]
    /// (`to == None`) or delivers a [`WireMessage::Offer`] to `peer` (`to == Some(peer)`).
    pub async fn send(
        &self,
        paths: &[PathBuf],
        to: Option<EndpointId>,
        note: Option<&str>,
        lan_only: bool,
    ) -> Result<SendOutcome, CoreError> {
        if paths.is_empty() {
            return Err(CoreError::EmptyPaths);
        }

        let single_source = if paths.len() == 1 {
            paths
                .first()
                .and_then(|p| snapshot_file(p).ok().map(|fp| (p.clone(), fp)))
        } else {
            None
        };

        let mut scanned: Vec<ScannedFile> = Vec::new();
        for p in paths {
            let mut entries = self.fs.scan_path(p)?;
            scanned.append(&mut entries);
        }
        if !scanned.iter().any(|entry| !entry.is_dir) {
            return Err(CoreError::Safety(arc_safety::SafetyError::EmptySelection));
        }

        let top_names: Vec<String> = scanned
            .iter()
            .filter(|e| !e.is_dir)
            .take(MAX_TOP_NAMES)
            .map(|e| sanitize_display(&e.rel_path.to_string_lossy(), DISPLAY_WIDTH_CAP))
            .collect();
        let sanitized_note = note.map(sanitize_note);

        let share = self.data_plane.send_file(scanned, lan_only).await?;
        let now = self.clock.now_unix();
        let expires_at_unix = now.saturating_add(DEFAULT_OFFER_TTL_SECS);

        if let Some(peer) = to {
            self.send_peer_offer(
                peer,
                share,
                top_names,
                sanitized_note,
                now,
                expires_at_unix,
                lan_only,
                single_source,
            )
            .await
        } else {
            self.create_share_ticket(&share, expires_at_unix, single_source)
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_peer_offer(
        &self,
        peer: EndpointId,
        share: crate::traits::PreparedShare,
        top_names: Vec<String>,
        note: Option<String>,
        now: u64,
        expires_at_unix: u64,
        lan_only: bool,
        single_source: Option<(PathBuf, FileFingerprint)>,
    ) -> Result<SendOutcome, CoreError> {
        let (id, summary) = {
            let mut guard = self.lock_state();
            let id = guard.alloc_offer_id(now, &share.root_hash);
            let summary = OfferSummary {
                offer_id: id,
                root_hash: share.root_hash,
                file_count: share.file_count,
                total_bytes: share.total_bytes,
                top_names,
                note,
                expires_at_unix,
            };
            summary.validate()?;
            guard.offers.insert_outbound(peer, summary.clone(), now)?;
            guard.offers.transition(&id, OfferState::Queued, now)?;

            let transfer_id = encode_hex(&id);
            let mut tracked = TrackedTransfer::new(transfer_id, share.total_bytes, now);
            tracked.state = TransferLifecycle::Queued;
            if let Some((src_path, fp)) = single_source {
                tracked.source_path = Some(src_path);
                tracked.source_fingerprint = Some(fp);
            }
            guard.transfers.insert(tracked.transfer_id.clone(), tracked);
            (id, summary)
        };

        let transfer_id = encode_hex(&id);
        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id: id,
            state: OfferState::Queued.label(),
            reason: None,
        });

        match self
            .transport
            .send_wire(peer, WireMessage::Offer(summary), lan_only)
            .await
        {
            Ok(()) => {
                let _ = self.transition_offer(&id, OfferState::Delivered);
                self.events.emit(CoreEvent::OfferStateChanged {
                    offer_id: id,
                    state: OfferState::Delivered.label(),
                    reason: None,
                });
                Ok(SendOutcome {
                    transfer_id,
                    ticket: None,
                    state: SendOutcomeState::Queued,
                })
            }
            Err(err) => {
                self.fail_offer(&id, &err.to_string());
                self.fail_transfer_state(&transfer_id);
                Err(err)
            }
        }
    }

    fn create_share_ticket(
        &self,
        share: &crate::traits::PreparedShare,
        expires_at_unix: u64,
        single_source: Option<(PathBuf, FileFingerprint)>,
    ) -> Result<SendOutcome, CoreError> {
        let now = self.clock.now_unix();
        let safe_name = sanitize_display(&share.primary_name, DISPLAY_WIDTH_CAP);
        let ticket = Ticket {
            endpoint_id: self.transport.endpoint_id(),
            root_hash: share.root_hash,
            file_name: safe_name,
            total_bytes: share.total_bytes,
            expires_at_unix,
        };
        let encoded = ticket.encode()?;
        let transfer_id = encode_hex(&share.root_hash[..16]);

        {
            let mut guard = self.lock_state();
            let mut tracked = TrackedTransfer::new(transfer_id.clone(), share.total_bytes, now);
            tracked.state = TransferLifecycle::Queued;
            if let Some((src_path, fp)) = single_source {
                tracked.source_path = Some(src_path);
                tracked.source_fingerprint = Some(fp);
            }
            guard.transfers.insert(transfer_id.clone(), tracked);
        }

        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.clone(),
            state: "queued",
            bytes_transferred: 0,
            total_bytes: share.total_bytes,
        });

        Ok(SendOutcome {
            transfer_id,
            ticket: Some(encoded),
            state: SendOutcomeState::Queued,
        })
    }

    /// Decodes a share [`Ticket`], attaches to an active duplicate transfer if one is in flight (`D09`),
    /// verifies disk space & expiry, fetches via [`DataPlane`], and validates the resulting hash and byte count.
    pub async fn get_by_ticket(
        &self,
        encoded_ticket: &str,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let now = self.clock.now_unix();
        let ticket = Ticket::decode(encoded_ticket, now)?;

        // Reject unsafe traversal names inside untrusted tickets (`C01`).
        let safe_rel = sanitize_rel_path(&ticket.file_name)?;
        let transfer_id = encode_hex(&ticket.root_hash[..16]);

        let existing_rx = {
            let guard = self.lock_state();
            guard.in_flight.get(&transfer_id).cloned()
        };
        if let Some(rx) = existing_rx {
            return await_in_flight(rx).await;
        }

        self.fs.create_dir_all(out_dir)?;
        let available = self.fs.available_space(out_dir)?;
        if available < ticket.total_bytes {
            return Err(CoreError::InsufficientSpace {
                required: ticket.total_bytes,
                available,
            });
        }

        let guard_or_rx: Result<InFlightGuard<'_>, watch::Receiver<Option<InFlightOutcome>>> = {
            let mut guard = self.lock_state();
            if let Some(rx) = guard.in_flight.get(&transfer_id).cloned() {
                Err(rx)
            } else {
                let (tx, rx) = watch::channel(None);
                guard.in_flight.insert(transfer_id.clone(), rx);
                guard.transfers.insert(
                    transfer_id.clone(),
                    TrackedTransfer::new(transfer_id.clone(), ticket.total_bytes, now),
                );
                Ok(InFlightGuard {
                    state: &self.state,
                    transfer_id: transfer_id.clone(),
                    tx: Some(tx),
                    completed: false,
                })
            }
        };
        let guard_handle = match guard_or_rx {
            Ok(g) => g,
            Err(rx) => return await_in_flight(rx).await,
        };

        let result = self
            .execute_ticket_fetch(transfer_id, ticket, safe_rel, out_dir)
            .await;

        let outcome = match &result {
            Ok(ok) => InFlightOutcome::Ok(ok.clone()),
            Err(err) => InFlightOutcome::Err(InFlightError::from_core(err)),
        };
        guard_handle.finish(outcome);
        result
    }

    fn record_cancelled_history(&self, meta: &FetchMeta, offer_id: Option<OfferId>) {
        if let Some(oid) = offer_id {
            let _ = self.transition_offer(&oid, OfferState::Cancelled);
        }
        let rec = meta.history_record(
            meta.intended_dest.clone(),
            meta.expected_bytes,
            meta.expected_hash,
            HistoryStatus::Cancelled,
            self.clock.now_unix(),
            Some("transfer cancelled".to_owned()),
        );
        let _ = self.append_history_if_store(&rec, false);
    }

    fn record_failed_history(&self, meta: &FetchMeta, reason: String) {
        let rec = meta.history_record(
            meta.intended_dest.clone(),
            meta.expected_bytes,
            meta.expected_hash,
            HistoryStatus::Failed,
            self.clock.now_unix(),
            Some(reason),
        );
        let _ = self.append_history_if_store(&rec, false);
    }

    fn verify_fetched_payload(
        &self,
        meta: &FetchMeta,
        fetched: &FetchResult,
        check_size: bool,
        offer_id: Option<OfferId>,
    ) -> Result<(), CoreError> {
        if fetched.root_hash != meta.expected_hash {
            let expected = encode_hex(&meta.expected_hash);
            let actual = encode_hex(&fetched.root_hash);
            if let Some(oid) = offer_id {
                self.fail_offer(&oid, "BLAKE3 root hash mismatch");
            } else {
                self.events.emit(CoreEvent::TransferFailed {
                    transfer_id: meta.transfer_id.clone(),
                    reason: "BLAKE3 root hash mismatch".to_owned(),
                });
            }
            self.fail_transfer_state(&meta.transfer_id);
            self.record_failed_history(meta, "BLAKE3 root hash mismatch".to_owned());
            return Err(CoreError::IntegrityMismatch { expected, actual });
        }

        if check_size && fetched.bytes_received != meta.expected_bytes {
            self.fail_transfer_state(&meta.transfer_id);
            self.record_failed_history(meta, "received byte size mismatch".to_owned());
            self.events.emit(CoreEvent::TransferFailed {
                transfer_id: meta.transfer_id.clone(),
                reason: "received byte size mismatch".to_owned(),
            });
            return Err(CoreError::SizeMismatch {
                expected: meta.expected_bytes,
                actual: fetched.bytes_received,
            });
        }

        Ok(())
    }

    async fn finalize_fetched_transfer(
        &self,
        meta: &FetchMeta,
        fetched: FetchResult,
        check_size: bool,
        emit_verify_progress: bool,
        offer_id: Option<OfferId>,
    ) -> Result<GetOutcome, CoreError> {
        if let Err(err) = self.wait_if_paused(&meta.transfer_id).await {
            self.record_cancelled_history(meta, offer_id);
            return Err(err);
        }

        if let Err(err) = self.enter_verifying(&meta.transfer_id, fetched.bytes_received) {
            self.record_cancelled_history(meta, offer_id);
            return Err(err);
        }

        if let Some(oid) = offer_id {
            self.transition_offer(&oid, OfferState::Verifying)?;
        }
        if emit_verify_progress {
            self.events.emit(CoreEvent::TransferProgress {
                transfer_id: meta.transfer_id.clone(),
                state: OfferState::Verifying.label(),
                bytes_transferred: fetched.bytes_received,
                total_bytes: meta.expected_bytes,
            });
        }

        self.verify_fetched_payload(meta, &fetched, check_size, offer_id)?;

        if let Err(err) = self.commit_transfer(&meta.transfer_id, fetched.bytes_received) {
            self.record_cancelled_history(meta, None);
            return Err(err);
        }

        if let Some(oid) = offer_id {
            self.transition_offer(&oid, OfferState::Complete)?;
        }

        let published_dest = fetched.out_dir.join(&meta.rel_path);
        let completed_rec = meta.history_record(
            published_dest,
            fetched.bytes_received,
            fetched.root_hash,
            HistoryStatus::Completed,
            self.clock.now_unix(),
            None,
        );
        self.append_history_if_store(&completed_rec, true)?;

        self.events.emit(CoreEvent::TransferComplete {
            transfer_id: meta.transfer_id.clone(),
            files_received: fetched.files_received,
            bytes_received: fetched.bytes_received,
        });

        Ok(GetOutcome {
            transfer_id: meta.transfer_id.clone(),
            out_dir: fetched.out_dir,
            files_received: fetched.files_received,
            bytes_received: fetched.bytes_received,
        })
    }

    async fn execute_ticket_fetch(
        &self,
        transfer_id: String,
        ticket: Ticket,
        safe_rel: PathBuf,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let meta = FetchMeta {
            transfer_id: transfer_id.clone(),
            expected_hash: ticket.root_hash,
            expected_bytes: ticket.total_bytes,
            peer_hex: encode_hex(&ticket.endpoint_id),
            file_name: sanitize_display(&ticket.file_name, DISPLAY_WIDTH_CAP),
            intended_dest: out_dir.join(&safe_rel),
            rel_path: safe_rel,
        };

        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.clone(),
            state: OfferState::Transferring.label(),
            bytes_transferred: 0,
            total_bytes: meta.expected_bytes,
        });

        let fetched = match self
            .data_plane
            .fetch_by_ticket(ticket, out_dir.to_path_buf())
            .await
        {
            Ok(res) => res,
            Err(err) => {
                let reason = sanitize_display(&err.to_string(), DISPLAY_WIDTH_CAP);
                self.fail_transfer_state(&transfer_id);
                self.record_failed_history(&meta, reason.clone());
                self.events.emit(CoreEvent::TransferFailed {
                    transfer_id,
                    reason,
                });
                return Err(err);
            }
        };

        self.finalize_fetched_transfer(&meta, fetched, true, true, None)
            .await
    }

    /// Processes an incoming offer from `from`, validating, sanitizing, deduplicating,
    /// and bounding the pending queue to [`crate::state::MAX_PENDING_OFFERS`].
    pub fn receive_offer(
        &self,
        from: EndpointId,
        summary: OfferSummary,
    ) -> Result<OfferAction, CoreError> {
        summary.validate()?;
        let now = self.clock.now_unix();
        let offer_id = summary.offer_id;

        let sanitized_names: Vec<String> = summary
            .top_names
            .iter()
            .map(|n| sanitize_display(n, DISPLAY_WIDTH_CAP))
            .collect();
        let sanitized_note = summary
            .note
            .as_deref()
            .map(|n| sanitize_display(n, DISPLAY_WIDTH_CAP));
        let file_count = summary.file_count;
        let total_bytes = summary.total_bytes;
        let expires_at_unix = summary.expires_at_unix;

        let outcome = {
            let mut guard = self.lock_state();
            guard.offers.insert_inbound(from, summary, now)?
        };

        match outcome {
            InboundInsertOutcome::Inserted { evicted } => {
                if let Some(evicted_id) = evicted {
                    self.events.emit(CoreEvent::OfferStateChanged {
                        offer_id: evicted_id,
                        state: OfferState::Expired.label(),
                        reason: Some("evicted due to pending offer cap".to_owned()),
                    });
                }
                self.events.emit(CoreEvent::OfferReceived {
                    offer_id,
                    from,
                    file_count,
                    total_bytes,
                    top_names: sanitized_names,
                    note: sanitized_note,
                    expires_at_unix,
                });
                Ok(OfferAction::Pending(offer_id))
            }
            InboundInsertOutcome::Duplicate | InboundInsertOutcome::DeclinedCooldown => {
                Ok(OfferAction::IgnoredDuplicate)
            }
        }
    }

    /// Accepts a pending inbound offer, sends the acceptance reply, and downloads + verifies payload.
    ///
    /// Attaches concurrent duplicate requests for the same `offer_id` while in flight (`D09`).
    pub async fn accept_offer(
        &self,
        offer_id: OfferId,
        selection: Option<Vec<usize>>,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let transfer_id = encode_hex(&offer_id);
        let existing_rx = {
            let guard = self.lock_state();
            guard.in_flight.get(&transfer_id).cloned()
        };
        if let Some(rx) = existing_rx {
            return await_in_flight(rx).await;
        }

        let record = self.transition_offer(
            &offer_id,
            OfferState::Accepted {
                selection: selection.clone(),
            },
        )?;

        self.fs.create_dir_all(out_dir)?;
        let available = self.fs.available_space(out_dir)?;
        if available < record.summary.total_bytes {
            self.fail_offer(
                &offer_id,
                &format!(
                    "insufficient space: need {}, have {}",
                    record.summary.total_bytes, available
                ),
            );
            return Err(CoreError::InsufficientSpace {
                required: record.summary.total_bytes,
                available,
            });
        }

        let now = self.clock.now_unix();
        let guard_handle = {
            let mut guard = self.lock_state();
            let (tx, rx) = watch::channel(None);
            guard.in_flight.insert(transfer_id.clone(), rx);
            guard.transfers.insert(
                transfer_id.clone(),
                TrackedTransfer::new(transfer_id.clone(), record.summary.total_bytes, now),
            );
            InFlightGuard {
                state: &self.state,
                transfer_id: transfer_id.clone(),
                tx: Some(tx),
                completed: false,
            }
        };

        let result = self
            .execute_offer_fetch(offer_id, transfer_id, record, selection, out_dir)
            .await;

        let outcome = match &result {
            Ok(ok) => InFlightOutcome::Ok(ok.clone()),
            Err(err) => InFlightOutcome::Err(InFlightError::from_core(err)),
        };
        guard_handle.finish(outcome);
        result
    }

    async fn execute_offer_fetch(
        &self,
        offer_id: OfferId,
        transfer_id: String,
        record: OfferRecord,
        selection: Option<Vec<usize>>,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let file_name = record.summary.top_names.first().map_or_else(
            || "offer".to_owned(),
            |n| sanitize_display(n, DISPLAY_WIDTH_CAP),
        );
        let dest_rel = sanitize_rel_path(&file_name)
            .unwrap_or_else(|_| PathBuf::from(sanitize_component(&file_name)));
        let meta = FetchMeta {
            transfer_id: transfer_id.clone(),
            expected_hash: record.summary.root_hash,
            expected_bytes: record.summary.total_bytes,
            peer_hex: encode_hex(&record.peer),
            file_name,
            intended_dest: out_dir.join(&dest_rel),
            rel_path: dest_rel,
        };

        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: "accepted",
            reason: None,
        });

        if let Err(err) = self
            .transport
            .accept_offer(record.peer, offer_id, selection.clone())
            .await
        {
            self.fail_offer(&offer_id, &err.to_string());
            self.fail_transfer_state(&transfer_id);
            return Err(err);
        }

        self.transition_offer(&offer_id, OfferState::Transferring)?;
        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.clone(),
            state: OfferState::Transferring.label(),
            bytes_transferred: 0,
            total_bytes: meta.expected_bytes,
        });

        let fetched = match self
            .data_plane
            .fetch_offer(
                record.peer,
                record.summary.clone(),
                selection,
                out_dir.to_path_buf(),
            )
            .await
        {
            Ok(res) => res,
            Err(err) => {
                let reason = sanitize_display(&err.to_string(), DISPLAY_WIDTH_CAP);
                self.fail_offer(&offer_id, &reason);
                self.fail_transfer_state(&transfer_id);
                self.record_failed_history(&meta, reason.clone());
                self.events.emit(CoreEvent::TransferFailed {
                    transfer_id,
                    reason,
                });
                return Err(err);
            }
        };

        self.finalize_fetched_transfer(&meta, fetched, false, false, Some(offer_id))
            .await
    }

    /// Declines a pending inbound offer and notifies the sender.
    pub async fn decline_offer(&self, offer_id: OfferId, reason: &str) -> Result<(), CoreError> {
        let safe_reason = sanitize_note(reason);
        let record = self.transition_offer(
            &offer_id,
            OfferState::Declined {
                reason: safe_reason.clone(),
            },
        )?;

        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: "declined",
            reason: Some(safe_reason.clone()),
        });

        self.transport
            .send_wire(
                record.peer,
                WireMessage::OfferReply {
                    offer_id,
                    kind: OfferReplyKind::Decline {
                        reason: safe_reason,
                    },
                },
                false,
            )
            .await
    }

    /// Cancels an active offer and sends a [`WireMessage::Cancel`] to the peer.
    pub async fn cancel_offer(&self, offer_id: OfferId) -> Result<(), CoreError> {
        let now = self.clock.now_unix();
        let transfer_id = encode_hex(&offer_id);
        let record = {
            let mut guard = self.lock_state();
            let rec = guard
                .offers
                .transition(&offer_id, OfferState::Cancelled, now)?;
            if let Some(entry) = guard.transfers.get_mut(&transfer_id)
                && !entry.state.is_terminal()
            {
                entry.cancelled = true;
                entry.paused = false;
                entry.state = TransferLifecycle::Cancelled;
                entry.notify.notify_waiters();
            }
            rec
        };

        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: OfferState::Cancelled.label(),
            reason: None,
        });

        self.transport
            .send_wire(record.peer, WireMessage::Cancel { offer_id }, false)
            .await
    }

    /// Processes an incoming control-plane [`WireMessage`] from `from`.
    pub fn handle_wire_message(&self, from: EndpointId, msg: WireMessage) -> Result<(), CoreError> {
        msg.validate()?;
        let now = self.clock.now_unix();

        match msg {
            WireMessage::Hello { version, .. } => {
                check_protocol_version(version)?;
                Ok(())
            }
            WireMessage::Offer(summary) => {
                let _ = self.receive_offer(from, summary)?;
                Ok(())
            }
            WireMessage::OfferReply { offer_id, kind } => {
                let mut guard = self.lock_state();
                // Ensure outbound offer is in Pending before applying Accept/Decline.
                if let Some(rec) = guard.offers.get(&offer_id)
                    && matches!(rec.state, OfferState::Delivered)
                {
                    let _ = guard.offers.transition(&offer_id, OfferState::Pending, now);
                }

                match kind {
                    OfferReplyKind::Accept { selection } => {
                        let _ = guard.offers.transition(
                            &offer_id,
                            OfferState::Accepted { selection },
                            now,
                        )?;
                        drop(guard);
                        self.events.emit(CoreEvent::OfferStateChanged {
                            offer_id,
                            state: "accepted",
                            reason: None,
                        });
                    }
                    OfferReplyKind::Decline { reason } => {
                        let safe_reason = sanitize_display(&reason, DISPLAY_WIDTH_CAP);
                        let _ = guard.offers.transition(
                            &offer_id,
                            OfferState::Declined {
                                reason: safe_reason.clone(),
                            },
                            now,
                        )?;
                        drop(guard);
                        self.events.emit(CoreEvent::OfferStateChanged {
                            offer_id,
                            state: "declined",
                            reason: Some(safe_reason),
                        });
                    }
                    OfferReplyKind::Defer => {
                        if guard.offers.get(&offer_id).is_none() {
                            return Err(CoreError::OfferNotFound {
                                offer_id: encode_hex(&offer_id),
                            });
                        }
                    }
                }
                Ok(())
            }
            WireMessage::Cancel { offer_id } => {
                let transfer_id = encode_hex(&offer_id);
                let mut guard = self.lock_state();
                let _ = guard
                    .offers
                    .transition(&offer_id, OfferState::Cancelled, now)?;
                if let Some(entry) = guard.transfers.get_mut(&transfer_id)
                    && !entry.state.is_terminal()
                {
                    entry.cancelled = true;
                    entry.paused = false;
                    entry.state = TransferLifecycle::Cancelled;
                    entry.notify.notify_waiters();
                }
                drop(guard);
                self.events.emit(CoreEvent::OfferStateChanged {
                    offer_id,
                    state: OfferState::Cancelled.label(),
                    reason: Some("cancelled by sender".to_owned()),
                });
                Ok(())
            }
            WireMessage::PairInit { .. }
            | WireMessage::PairResponse { .. }
            | WireMessage::PairConfirm { .. }
            | WireMessage::PairReject { .. } => Ok(()),
        }
    }
}

async fn await_in_flight(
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

fn hash_file_blake3(path: &Path) -> Result<([u8; 32], u64), CoreError> {
    let mut file = File::open(path).map_err(arc_safety::SafetyError::from)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 65_536];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(arc_safety::SafetyError::from)?;
        if n == 0 {
            break;
        }
        let slice = buf.get(..n).unwrap_or(&[]);
        hasher.update(slice);
        let n_u64 = u64::try_from(n).unwrap_or(u64::MAX);
        total = total.saturating_add(n_u64);
    }
    Ok((*hasher.finalize().as_bytes(), total))
}

/// Parses a 64-character hex string into a 32-byte [`EndpointId`].
pub fn parse_endpoint_id(hex: &str) -> Result<EndpointId, CoreError> {
    let trimmed = hex.trim();
    if trimmed.len() != 64 {
        return Err(CoreError::InvalidEndpointId(format!(
            "expected 64 hex chars, got {}",
            trimmed.len()
        )));
    }
    let mut out = [0u8; 32];
    for (idx, chunk) in trimmed.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let hi = decode_nibble(chunk[0])?;
        let lo = decode_nibble(chunk[1])?;
        if let Some(slot) = out.get_mut(idx) {
            *slot = (hi << 4) | lo;
        }
    }
    Ok(out)
}

fn sanitize_note(raw: &str) -> String {
    let mut s = sanitize_display(raw, MAX_NOTE_BYTES);
    while s.len() > MAX_NOTE_BYTES {
        s.pop();
    }
    s
}

fn decode_nibble(b: u8) -> Result<u8, CoreError> {
    match b {
        b'0'..=b'9' => Ok(b.saturating_sub(b'0')),
        b'a'..=b'f' => Ok(b.saturating_sub(b'a').saturating_add(10)),
        b'A'..=b'F' => Ok(b.saturating_sub(b'A').saturating_add(10)),
        _ => Err(CoreError::InvalidEndpointId(
            "non-hex character in endpoint id".to_owned(),
        )),
    }
}
