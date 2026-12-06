//! `ArcEngine` coordinating state transitions, `arc-proto`, `arc-safety`, `arc-storage`, `Transport`, `DataPlane`, `Clock`, `Fs`, and `EventSink`.

mod control;
mod fetch;
mod offers;
mod send;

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
use arc_storage::{ArcStore, HistoryFile, HistoryRecord, HistoryStatus};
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

    /// Cancels the transfer and wakes anything waiting on it. No-op once finished.
    fn mark_cancelled(&mut self) {
        if self.state.is_terminal() {
            return;
        }
        self.cancelled = true;
        self.paused = false;
        self.state = TransferLifecycle::Cancelled;
        self.notify.notify_waiters();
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
            files: Vec::new(),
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

    /// Sweeps expired offers and emits `OfferStateChanged` events for each.
    pub fn sweep_expired(&self) -> Vec<OfferId> {
        let now = self.clock.now_unix();
        let expired = {
            let mut guard = self.lock_state();
            guard.offers.sweep_expired(now)
        };
        for id in &expired {
            self.forget_pending_offer(id);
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
                    if let Some(entry) = guard.transfers.get_mut(&tid) {
                        entry.mark_cancelled();
                    }
                    aborted.push(oid);
                }
            }
            aborted
        };

        for oid in &cancelled {
            self.forget_pending_offer(oid);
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
        let result = self.lock_state().offers.transition(offer_id, next, now);
        let finished = match &result {
            Ok(record) => record.state.is_terminal(),
            Err(err) => matches!(err, CoreError::OfferExpired { .. }),
        };
        if finished {
            self.forget_pending_offer(offer_id);
        }
        result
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

    /// Waits until `ready` holds for the tracked transfer. Returns `false` if it is unknown.
    async fn wait_for_transfer(
        &self,
        transfer_id: &str,
        ready: impl Fn(&TrackedTransfer) -> bool + Send,
    ) -> bool {
        let Some(notify) = self
            .lock_state()
            .transfers
            .get(transfer_id)
            .map(|entry| Arc::clone(&entry.notify))
        else {
            return false;
        };
        loop {
            // Register before checking so a change between the check and the await is not lost.
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            match self.lock_state().transfers.get(transfer_id) {
                Some(entry) if !ready(entry) => {}
                Some(_) => return true,
                None => return false,
            }
            notified.await;
        }
    }

    async fn wait_if_paused(&self, transfer_id: &str) -> Result<(), CoreError> {
        self.wait_for_transfer(transfer_id, |t| t.cancelled || !t.paused)
            .await;
        let cancelled = self
            .lock_state()
            .transfers
            .get(transfer_id)
            .is_some_and(|t| t.cancelled);
        if cancelled {
            Err(CoreError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Runs a download that pause and cancel can interrupt.
    ///
    /// Interrupting drops the download future, which stops network traffic. Resuming starts a
    /// new one; the data plane keeps verified blocks, so only the missing part is fetched.
    async fn run_interruptible<Fut>(
        &self,
        transfer_id: &str,
        mut start: impl FnMut() -> Fut + Send,
    ) -> Result<FetchResult, CoreError>
    where
        Fut: Future<Output = Result<FetchResult, CoreError>> + Send,
    {
        loop {
            self.wait_if_paused(transfer_id).await?;
            let interrupted = async {
                if !self
                    .wait_for_transfer(transfer_id, |t| t.cancelled || t.paused)
                    .await
                {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                biased;
                () = interrupted => {}
                result = start() => return result,
            }
        }
    }

    /// Marks a transfer whose files are all downloaded; it can no longer be paused or cancelled.
    fn enter_verifying(&self, transfer_id: &str, bytes_transferred: u64) {
        self.advance_transfer(transfer_id, TransferLifecycle::Verifying, bytes_transferred);
    }

    fn commit_transfer(&self, transfer_id: &str, bytes_received: u64) {
        self.advance_transfer(transfer_id, TransferLifecycle::Completed, bytes_received);
    }

    fn advance_transfer(&self, transfer_id: &str, state: TransferLifecycle, bytes: u64) {
        let now_ms = self.clock.now_unix().saturating_mul(1000);
        let mut guard = self.lock_state();
        if let Some(entry) = guard.transfers.get_mut(transfer_id) {
            entry.cancelled = false;
            entry.paused = false;
            entry.state = state;
            entry.bytes_transferred = bytes;
            entry.estimator.record(bytes, entry.total_bytes, now_ms);
        }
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
