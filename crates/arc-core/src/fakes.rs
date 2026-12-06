//! Deterministic in-memory fake implementations for `arc-core` traits.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use arc_proto::{OfferSummary, Ticket, WireMessage};
use arc_safety::ScannedFile;

use crate::error::CoreError;
use crate::traits::{
    BoxFuture, Clock, CoreEvent, DataPlane, EndpointId, EventSink, FetchResult, Fs, OfferId,
    PreparedShare, ProbeCheck, ProbeStatus, ProgressFn, RootHash, Transport,
};

/// Deterministic manual clock backed by an [`AtomicU64`].
#[derive(Debug)]
pub struct FakeClock {
    now_unix: AtomicU64,
}

impl FakeClock {
    /// Creates a fake clock initialized to `initial_unix`.
    #[must_use]
    pub const fn new(initial_unix: u64) -> Self {
        Self {
            now_unix: AtomicU64::new(initial_unix),
        }
    }

    /// Advances the clock forward by `secs`.
    pub fn advance(&self, secs: u64) {
        self.now_unix.fetch_add(secs, Ordering::SeqCst);
    }

    /// Sets the clock to an exact Unix timestamp.
    pub fn set(&self, unix: u64) {
        self.now_unix.store(unix, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_unix(&self) -> u64 {
        self.now_unix.load(Ordering::SeqCst)
    }
}

#[derive(Debug)]
struct FakeFsState {
    files: BTreeMap<PathBuf, Vec<u8>>,
    dirs: Vec<PathBuf>,
    available_space: u64,
}

/// Deterministic in-memory [`Fs`] implementation.
#[derive(Debug, Clone)]
pub struct FakeFs {
    inner: Arc<Mutex<FakeFsState>>,
}

impl Default for FakeFs {
    fn default() -> Self {
        Self::new(u64::MAX)
    }
}

impl FakeFs {
    /// Creates an empty in-memory filesystem with `available_space` free bytes.
    #[must_use]
    pub fn new(available_space: u64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(FakeFsState {
                files: BTreeMap::new(),
                dirs: Vec::new(),
                available_space,
            })),
        }
    }

    /// Inserts or replaces an in-memory file.
    pub fn insert_file(&self, path: impl Into<PathBuf>, contents: Vec<u8>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.files.insert(path.into(), contents);
    }

    /// Adjusts reported free disk space.
    pub fn set_available_space(&self, bytes: u64) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.available_space = bytes;
    }

    /// Returns stored bytes for `path`, if present.
    #[must_use]
    pub fn read_file(&self, path: &Path) -> Option<Vec<u8>> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.files.get(path).cloned()
    }
}

impl Fs for FakeFs {
    fn scan_path(&self, path: &Path) -> Result<Vec<ScannedFile>, CoreError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        if let Some(bytes) = guard.files.get(path) {
            let name = path.file_name().ok_or_else(|| {
                CoreError::Safety(arc_safety::SafetyError::InvalidPath(
                    "missing file name".to_owned(),
                ))
            })?;
            return Ok(vec![ScannedFile {
                rel_path: PathBuf::from(name),
                abs_path: path.to_path_buf(),
                size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                is_dir: false,
            }]);
        }

        let mut matched = Vec::new();
        for (file_path, bytes) in &guard.files {
            if let Ok(rel) = file_path.strip_prefix(path)
                && !rel.as_os_str().is_empty()
            {
                matched.push(ScannedFile {
                    rel_path: rel.to_path_buf(),
                    abs_path: file_path.clone(),
                    size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                    is_dir: false,
                });
            }
        }

        if matched.is_empty() {
            return Err(CoreError::Safety(arc_safety::SafetyError::PathNotFound {
                path: path.to_path_buf(),
            }));
        }
        Ok(matched)
    }

    fn available_space(&self, _dir: &Path) -> Result<u64, CoreError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(guard.available_space)
    }

    fn create_dir_all(&self, dir: &Path) -> Result<(), CoreError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.dirs.push(dir.to_path_buf());
        Ok(())
    }

    fn exists(&self, path: &Path) -> bool {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.files.contains_key(path) || guard.dirs.iter().any(|d| d == path)
    }
}

/// Thread-safe event recorder implementing [`EventSink`].
#[derive(Debug, Default, Clone)]
pub struct RecordingEventSink {
    events: Arc<Mutex<Vec<CoreEvent>>>,
}

impl RecordingEventSink {
    /// Creates an empty recorder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a cloned snapshot of all recorded events.
    #[must_use]
    pub fn events(&self) -> Vec<CoreEvent> {
        let guard = self
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clone()
    }

    /// Clears recorded events.
    pub fn clear(&self) {
        let mut guard = self
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.clear();
    }
}

impl EventSink for RecordingEventSink {
    fn emit(&self, event: CoreEvent) {
        let mut guard = self
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.push(event);
    }
}

/// Recorded wire message transmitted through [`FakeTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentWire {
    /// Target peer endpoint ID.
    pub peer: EndpointId,
    /// Wire message payload.
    pub message: WireMessage,
    /// Whether LAN-only mode was requested.
    pub lan_only: bool,
}

#[derive(Debug)]
struct FakeTransportState {
    sent: Vec<SentWire>,
    accepted: Vec<(EndpointId, OfferId, Option<Vec<usize>>)>,
    probe_checks: Vec<ProbeCheck>,
    fail_send: Option<String>,
}

/// Deterministic in-memory [`Transport`] for unit and simulation tests.
#[derive(Debug, Clone)]
pub struct FakeTransport {
    endpoint_id: EndpointId,
    inner: Arc<Mutex<FakeTransportState>>,
}

impl FakeTransport {
    /// Creates a fake transport with the given 32-byte `endpoint_id`.
    #[must_use]
    pub fn new(endpoint_id: EndpointId) -> Self {
        Self {
            endpoint_id,
            inner: Arc::new(Mutex::new(FakeTransportState {
                sent: Vec::new(),
                accepted: Vec::new(),
                probe_checks: vec![ProbeCheck {
                    name: "fake_transport".to_owned(),
                    status: ProbeStatus::Ok,
                    detail: "in-memory transport ready".to_owned(),
                }],
                fail_send: None,
            })),
        }
    }

    /// Injects an error on subsequent `send_wire` calls (pass `None` to clear).
    pub fn set_send_failure(&self, err: Option<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.fail_send = err;
    }

    /// Overrides returned [`ProbeCheck`] items for `doctor_probe`.
    pub fn set_probe_checks(&self, checks: Vec<ProbeCheck>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.probe_checks = checks;
    }

    /// Returns all wire messages sent via this transport.
    #[must_use]
    pub fn sent_wires(&self) -> Vec<SentWire> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sent.clone()
    }

    /// Returns all accepted offer calls recorded on this transport.
    #[must_use]
    pub fn accepted_offers(&self) -> Vec<(EndpointId, OfferId, Option<Vec<usize>>)> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.accepted.clone()
    }
}

impl Transport for FakeTransport {
    fn endpoint_id(&self) -> EndpointId {
        self.endpoint_id
    }

    fn send_wire(
        &self,
        peer: EndpointId,
        message: WireMessage,
        lan_only: bool,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(msg) = &guard.fail_send {
                return Err(CoreError::Transport(msg.clone()));
            }
            guard.sent.push(SentWire {
                peer,
                message,
                lan_only,
            });
            Ok(())
        })
    }

    fn accept_offer(
        &self,
        peer: EndpointId,
        offer_id: OfferId,
        selection: Option<Vec<usize>>,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.accepted.push((peer, offer_id, selection));
            Ok(())
        })
    }

    fn doctor_probe(&self) -> BoxFuture<'_, Result<Vec<ProbeCheck>, CoreError>> {
        Box::pin(async move {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(guard.probe_checks.clone())
        })
    }
}

#[derive(Debug, Clone)]
struct StoredShare {
    files: Vec<ScannedFile>,
    total_bytes: u64,
}

#[derive(Debug, Default)]
struct FakeDataPlaneState {
    shares: HashMap<RootHash, StoredShare>,
    corrupt_next_fetch: bool,
    fail_fetch: Option<String>,
}

/// Deterministic in-memory [`DataPlane`] paired with [`FakeFs`] or standalone shares.
#[derive(Debug, Clone)]
pub struct FakeDataPlane {
    inner: Arc<Mutex<FakeDataPlaneState>>,
}

impl Default for FakeDataPlane {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeDataPlane {
    /// Creates an empty in-memory data plane.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(FakeDataPlaneState::default())),
        }
    }

    /// Forces the next fetch to return a mismatched root hash (testing integrity verification).
    pub fn set_corrupt_next_fetch(&self, corrupt: bool) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.corrupt_next_fetch = corrupt;
    }

    /// Forces fetch operations to fail with an injected error message.
    pub fn set_fetch_failure(&self, err: Option<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.fail_fetch = err;
    }

    /// Pre-registers a synthetic share under `root_hash` (e.g., for cross-instance tests).
    pub fn register_share(&self, root_hash: RootHash, files: Vec<ScannedFile>) {
        let total_bytes = files
            .iter()
            .filter(|f| !f.is_dir)
            .fold(0u64, |acc, f| acc.saturating_add(f.size));
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .shares
            .insert(root_hash, StoredShare { files, total_bytes });
    }
}

impl DataPlane for FakeDataPlane {
    fn send_file(
        &self,
        files: Vec<ScannedFile>,
        _lan_only: bool,
    ) -> BoxFuture<'_, Result<PreparedShare, CoreError>> {
        Box::pin(async move {
            let mut total_bytes = 0u64;
            let mut file_count = 0u64;
            let mut primary_name = String::from("arc-share");
            let mut root_hash = [0u8; 32];

            for (idx, file) in files.iter().enumerate() {
                if !file.is_dir {
                    total_bytes = total_bytes.saturating_add(file.size);
                    file_count = file_count.saturating_add(1);
                    if file_count == 1 {
                        primary_name = file.rel_path.to_string_lossy().into_owned();
                    }
                }
                // Deterministic pseudo-hash over relative paths & sizes for fake tests.
                for (b_idx, b) in file
                    .rel_path
                    .to_string_lossy()
                    .as_bytes()
                    .iter()
                    .enumerate()
                {
                    let slot = (idx.wrapping_add(b_idx)) % 32;
                    root_hash[slot] ^= *b;
                }
                for (b_idx, b) in file.size.to_be_bytes().iter().enumerate() {
                    let slot = (idx.wrapping_add(b_idx)) % 32;
                    root_hash[slot] = root_hash[slot].wrapping_add(*b);
                }
            }

            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .shares
                .insert(root_hash, StoredShare { files, total_bytes });

            Ok(PreparedShare {
                root_hash,
                total_bytes,
                file_count,
                primary_name,
            })
        })
    }

    fn fetch_by_ticket<'a>(
        &'a self,
        ticket: Ticket,
        out_dir: PathBuf,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<FetchResult, CoreError>> {
        Box::pin(async move {
            progress(ticket.total_bytes / 2);
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(msg) = &guard.fail_fetch {
                return Err(CoreError::DataPlane(msg.clone()));
            }
            let share = guard
                .shares
                .get(&ticket.root_hash)
                .cloned()
                .ok_or_else(|| CoreError::DataPlane("ticket share not found".to_owned()))?;
            let files_received =
                u64::try_from(share.files.iter().filter(|f| !f.is_dir).count()).unwrap_or(u64::MAX);
            let mut root_hash = ticket.root_hash;
            if guard.corrupt_next_fetch {
                guard.corrupt_next_fetch = false;
                root_hash[0] ^= 0xFF;
            }
            Ok(FetchResult {
                root_hash,
                out_dir,
                files_received,
                bytes_received: share.total_bytes,
                files: Vec::new(),
            })
        })
    }

    fn fetch_offer<'a>(
        &'a self,
        _peer: EndpointId,
        summary: OfferSummary,
        selection: Option<Vec<usize>>,
        out_dir: PathBuf,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<FetchResult, CoreError>> {
        Box::pin(async move {
            progress(summary.total_bytes / 2);
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(msg) = &guard.fail_fetch {
                return Err(CoreError::DataPlane(msg.clone()));
            }
            let share = guard
                .shares
                .get(&summary.root_hash)
                .cloned()
                .ok_or_else(|| CoreError::DataPlane("offer share not found".to_owned()))?;

            let (files_received, bytes_received) = match selection {
                Some(indices) => {
                    let mut count = 0u64;
                    let mut bytes = 0u64;
                    for idx in indices {
                        if let Some(file) = share.files.get(idx)
                            && !file.is_dir
                        {
                            count = count.saturating_add(1);
                            bytes = bytes.saturating_add(file.size);
                        }
                    }
                    (count, bytes)
                }
                None => (
                    u64::try_from(share.files.iter().filter(|f| !f.is_dir).count())
                        .unwrap_or(u64::MAX),
                    share.total_bytes,
                ),
            };

            let mut root_hash = summary.root_hash;
            if guard.corrupt_next_fetch {
                guard.corrupt_next_fetch = false;
                root_hash[0] ^= 0xFF;
            }

            Ok(FetchResult {
                root_hash,
                out_dir,
                files_received,
                bytes_received,
                files: Vec::new(),
            })
        })
    }
}
