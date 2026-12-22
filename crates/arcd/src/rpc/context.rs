//! Shared runtime context for `arcd` IPC connections and background tasks.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use arc_core::{ArcEngine, RealFs, SystemClock};
use arc_notify::NotificationRouter;
use arc_storage::ArcStore;
use arc_transport_iroh::{IrohTransport, NetworkMode};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::events::DaemonEventSink;
use crate::identity::DaemonIdentityManager;

/// Concrete `ArcEngine` specialization used by `arcd`.
pub type DaemonEngine =
    ArcEngine<IrohTransport, IrohTransport, SystemClock, RealFs, DaemonEventSink>;

/// Shared daemon state accessed by connection handlers and background tasks.
#[derive(Debug)]
pub struct DaemonContext {
    /// Core transfer and offer state engine.
    pub engine: Arc<DaemonEngine>,
    /// Underlying `iroh` transport + `iroh-blobs` data plane.
    pub transport: IrohTransport,
    /// Persistent `redb` store for resume bitfields, history, and hash cache.
    pub store: Arc<ArcStore>,
    /// Resolved writable data directory.
    pub data_dir: PathBuf,
    /// Active daemon transport reachability mode (`Hybrid`, `LanOnly`, or `ForceRelay`).
    pub mode: NetworkMode,
    /// Identity, pairing, trust store, and outbox coordinator.
    pub identity: DaemonIdentityManager,
    /// Multi-channel notification router.
    pub notifier: Arc<NotificationRouter>,
    /// Daemon start instant for `status.uptime_secs`.
    pub started_at: Instant,
    active_transfers: AtomicU32,
    transfers_completed: AtomicU64,
    shutdown_notify: Arc<Notify>,
    shutting_down: AtomicBool,
    /// Last presence reported per contact fingerprint, to announce only changes.
    presence: Mutex<HashMap<String, String>>,
    /// Last pairing stage announced for the hosted pairing, to announce only changes.
    pair_stage: Mutex<Option<String>>,
    /// Tracked background transfer tasks (auto-accept & resumed downloads) drained on shutdown.
    bg_tasks: Mutex<Vec<JoinHandle<()>>>,
    /// Transfer IDs with an active in-process download task running in `arcd`.
    active_downloads: Mutex<HashSet<String>>,
}

impl DaemonContext {
    /// Constructs a new shared [`DaemonContext`].
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        engine: Arc<DaemonEngine>,
        transport: IrohTransport,
        store: Arc<ArcStore>,
        data_dir: PathBuf,
        mode: NetworkMode,
        identity: DaemonIdentityManager,
        notifier: Arc<NotificationRouter>,
        shutdown_notify: Arc<Notify>,
    ) -> Self {
        Self {
            engine,
            transport,
            store,
            data_dir,
            mode,
            identity,
            notifier,
            started_at: Instant::now(),
            active_transfers: AtomicU32::new(0),
            transfers_completed: AtomicU64::new(0),
            shutdown_notify,
            shutting_down: AtomicBool::new(false),
            presence: Mutex::new(HashMap::new()),
            pair_stage: Mutex::new(Some("idle:".to_owned())),
            bg_tasks: Mutex::new(Vec::new()),
            active_downloads: Mutex::new(HashSet::new()),
        }
    }

    /// Records `presence` for `fingerprint`; `true` when it differs from the last report.
    pub(crate) fn note_presence(&self, fingerprint: &str, presence: &str) -> bool {
        let mut guard = self
            .presence
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .insert(fingerprint.to_owned(), presence.to_owned())
            .is_none_or(|previous| previous != presence)
    }

    /// Records the hosted pairing's `stage`; `true` when it differs from the last report.
    pub(crate) fn note_pair_stage(&self, stage: &str) -> bool {
        let mut guard = self
            .pair_stage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.as_deref() == Some(stage) {
            return false;
        }
        *guard = Some(stage.to_owned());
        true
    }

    /// Stable CLI/RPC string label for [`Self::mode`].
    #[must_use]
    pub const fn network_mode_label(&self) -> &'static str {
        match self.mode {
            NetworkMode::LanOnly => "lan-only",
            NetworkMode::Hybrid => "hybrid",
            NetworkMode::ForceRelay => "force-relay",
        }
    }

    /// Requests a graceful daemon shutdown (`shutdown` RPC or OS signal).
    pub fn request_shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        self.shutdown_notify.notify_waiters();
    }

    /// Completes once shutdown has been requested.
    pub(crate) async fn shutdown_requested(&self) {
        // Register before checking the flag so a request cannot slip in between.
        let notified = self.shutdown_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !self.is_shutting_down() {
            notified.await;
        }
    }

    /// Returns `true` if shutdown has been requested.
    #[must_use]
    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    /// Spawns a tracked background task (e.g. auto-accept or resumed download) that is
    /// drained or aborted cleanly during daemon shutdown.
    pub(crate) fn spawn_background_task<F>(&self, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        if self.is_shutting_down() {
            return;
        }
        let handle = tokio::spawn(fut);
        let mut guard = self
            .bg_tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|h| !h.is_finished());
        guard.push(handle);
    }

    /// Takes all currently tracked background task handles for shutdown teardown.
    pub(crate) fn take_background_tasks(&self) -> Vec<JoinHandle<()>> {
        let mut guard = self
            .bg_tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut *guard)
    }

    pub(crate) fn enter_transfer(&self) -> ActiveTransferGuard<'_> {
        self.active_transfers.fetch_add(1, Ordering::SeqCst);
        ActiveTransferGuard(self)
    }

    pub(crate) fn enter_download(&self, transfer_id: String) -> ActiveDownloadGuard<'_> {
        let mut guard = self
            .active_downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(transfer_id.clone());
        drop(guard);
        ActiveDownloadGuard {
            ctx: self,
            transfer_id,
        }
    }

    #[must_use]
    pub(crate) fn has_active_download(&self, transfer_id: &str) -> bool {
        self.active_downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(transfer_id)
    }

    pub(crate) fn record_completed_transfer(&self) {
        self.transfers_completed.fetch_add(1, Ordering::SeqCst);
    }

    #[must_use]
    pub(crate) fn active_transfers_count(&self) -> u32 {
        self.active_transfers.load(Ordering::SeqCst)
    }

    #[must_use]
    pub(crate) fn transfers_completed_count(&self) -> u64 {
        self.transfers_completed.load(Ordering::SeqCst)
    }
}

pub(crate) struct ActiveTransferGuard<'a>(&'a DaemonContext);

impl Drop for ActiveTransferGuard<'_> {
    fn drop(&mut self) {
        self.0.active_transfers.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) struct ActiveDownloadGuard<'a> {
    ctx: &'a DaemonContext,
    transfer_id: String,
}

impl Drop for ActiveDownloadGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self
            .ctx
            .active_downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&self.transfer_id);
    }
}
