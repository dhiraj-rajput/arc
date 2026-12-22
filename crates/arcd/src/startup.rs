//! Brings up the store, identity, transport, engine and IPC listener.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use arc_core::{ArcEngine, Clock, RealFs, SystemClock};
use arc_ipc::{InstanceLock, LocalIpcListener, resolve_ipc_endpoint};
use arc_notify::{DesktopNotifier, NotificationRouter, TerminalBellNotifier};
use arc_storage::ArcStore;
use arc_transport_iroh::{IrohConfig, IrohTransport, NetworkMode};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use super::{
    BackgroundPumps, DaemonConfig, run_accept_loop, spawn_outbox_pump, spawn_route_pump,
    spawn_upload_pump, spawn_wire_pump,
};
use crate::env::{enforce_root_and_dir_policy, resolve_data_dir};
use crate::events::DaemonEventSink;
use crate::identity::DaemonIdentityManager;
use crate::janitor::{collect_pre_reconcile_tmp_dirs, run_startup_tmp_janitor};
use crate::rpc::{DaemonContext, DaemonEngine};

/// Handle to a running `arcd` instance.
#[derive(Debug)]
pub struct StartedDaemon {
    /// Bound IPC socket path / Windows named pipe.
    pub ipc_path: PathBuf,
    /// Resolved daemon data directory.
    pub data_dir: PathBuf,
    /// Underlying `IrohTransport` instance.
    pub transport: IrohTransport,
    /// Persistent `ArcStore` opened for this daemon.
    pub store: Arc<ArcStore>,
    /// Underlying `ArcEngine` instance.
    pub engine: Arc<DaemonEngine>,
    /// Persistent identity, `TrustStore`, pairing, and outbox manager.
    pub identity: DaemonIdentityManager,
    pub(super) shutdown_notify: Arc<Notify>,
    pub(super) ctx: Arc<DaemonContext>,
    pub(super) task: JoinHandle<anyhow::Result<()>>,
}

impl StartedDaemon {
    /// Returns a reference to the shared [`DaemonContext`] (used by in-process FFI embeddings).
    #[must_use]
    pub const fn context(&self) -> &Arc<DaemonContext> {
        &self.ctx
    }

    /// Triggers graceful shutdown and waits for the daemon loop and transport to close cleanly.
    pub async fn shutdown(self) -> anyhow::Result<()> {
        self.ctx.request_shutdown();
        self.shutdown_notify.notify_waiters();
        self.task.await.context("daemon task panicked or failed")?
    }
}

/// Initializes locks, `ArcStore`, startup reconciliation, `.arc-tmp` janitor, IPC listener,
/// `IrohTransport`, and `ArcEngine`, and spawns the accept loop.
pub async fn start_daemon(config: DaemonConfig) -> anyhow::Result<StartedDaemon> {
    start_daemon_with_store(config, None).await
}

/// Transport settings for the daemon's configuration.
fn build_iroh_config(config: &DaemonConfig, data_dir: &Path, secret: [u8; 32]) -> IrohConfig {
    let mut iroh_cfg = match config.mode {
        NetworkMode::LanOnly => IrohConfig::lan_only(data_dir),
        NetworkMode::Hybrid => IrohConfig::hybrid(data_dir),
        NetworkMode::ForceRelay => IrohConfig::force_relay(data_dir),
    }
    .with_relay_urls(config.relay_urls.clone())
    .with_relay_token(config.relay_token.clone())
    .with_public_relay_fallback(config.public_relay_fallback)
    .with_port(config.port)
    .with_secret_key(secret);
    iroh_cfg.mdns = config.mdns;
    iroh_cfg.loopback_only = config.loopback_only;
    if let Some(cc) = config.congestion_controller {
        iroh_cfg.congestion_controller = cc;
    }
    iroh_cfg
}

fn apply_persisted_transport_limits(transport: &IrohTransport, store: &ArcStore) {
    for key in [
        crate::rpc::CONFIG_MAX_UPLOAD_BPS,
        crate::rpc::CONFIG_MAX_DOWNLOAD_BPS,
    ] {
        if let Ok(Some(rec)) = store.get_config(key) {
            crate::rpc::apply_live_transport_config(transport, key, &rec.value_json);
        }
    }
}

async fn bind_transport_or_cleanup_ipc(
    iroh_cfg: IrohConfig,
    store: Arc<ArcStore>,
    ipc_path: &Path,
) -> anyhow::Result<IrohTransport> {
    match IrohTransport::bind_with_store(iroh_cfg, store).await {
        Ok(t) => Ok(t),
        Err(err) => {
            #[cfg(unix)]
            {
                let _ = std::fs::remove_file(ipc_path);
            }
            let _ = ipc_path;
            Err(err).context("failed to bind IrohTransport")
        }
    }
}

/// Starts `arcd` using an explicitly injected [`ArcStore`] (for deterministic tests),
/// or opens `data_dir.join("arc.redb")` when `injected_store` is `None`.
pub async fn start_daemon_with_store(
    config: DaemonConfig,
    injected_store: Option<Arc<ArcStore>>,
) -> anyhow::Result<StartedDaemon> {
    // `resolve_data_dir` normalizes lexically and enforces root/system-dir policy BEFORE
    // mutating permissions or writing probe files.
    let data_dir = resolve_data_dir(config.data_dir.as_deref())?;
    enforce_root_and_dir_policy(&data_dir)?;
    let config = crate::settings::with_user_settings(config, &data_dir, |k| std::env::var(k).ok());

    let ipc_path = match config.ipc_path.clone() {
        Some(p) => p,
        None => resolve_ipc_endpoint().context("failed to resolve local IPC endpoint")?,
    };

    let lock_path = data_dir.join("arcd.lock");
    let instance_lock = InstanceLock::acquire(&lock_path)
        .with_context(|| format!("failed to acquire instance lock `{}`", lock_path.display()))?;

    let (store, pre_reconcile_tmp_dirs, now_unix) =
        open_and_reconcile_store(&data_dir, injected_store)?;
    run_startup_tmp_janitor(&store, &data_dir, pre_reconcile_tmp_dirs, now_unix);
    let identity = DaemonIdentityManager::load_or_init(&data_dir, &store)?;

    let listener = LocalIpcListener::bind(&ipc_path)
        .await
        .with_context(|| format!("failed to bind IPC endpoint `{}`", ipc_path.display()))?;

    let iroh_cfg = build_iroh_config(&config, &data_dir, identity.device_secret_bytes());
    let transport = bind_transport_or_cleanup_ipc(iroh_cfg, Arc::clone(&store), &ipc_path).await?;
    apply_persisted_transport_limits(&transport, &store);

    let events = DaemonEventSink::with_transport(transport.clone());
    let engine = Arc::new(
        ArcEngine::new(
            transport.clone(),
            transport.clone(),
            SystemClock,
            RealFs,
            events,
        )
        .with_store(Arc::clone(&store)),
    );
    match engine.restore_pending_offers() {
        Ok(0) => {}
        Ok(restored) => info!(restored, "restored pending offers"),
        Err(err) => warn!(error = %err, "failed restoring pending offers"),
    }

    let notifier = Arc::new(NotificationRouter::new(vec![
        Arc::new(DesktopNotifier::new()),
        Arc::new(TerminalBellNotifier::new(false)),
    ]));

    let shutdown_notify = Arc::new(Notify::new());
    let ctx = Arc::new(DaemonContext::new(
        Arc::clone(&engine),
        transport.clone(),
        Arc::clone(&store),
        data_dir.clone(),
        config.mode,
        identity.clone(),
        notifier,
        Arc::clone(&shutdown_notify),
    ));

    let pumps = BackgroundPumps {
        wire: spawn_wire_pump(&ctx, &shutdown_notify),
        route: spawn_route_pump(&ctx, &transport, &engine, &shutdown_notify),
        outbox: spawn_outbox_pump(&ctx, &shutdown_notify),
        upload: spawn_upload_pump(&ctx, &shutdown_notify),
    };

    crate::rpc::resume_interrupted_downloads(&ctx);

    info!(
        version = env!("CARGO_PKG_VERSION"),
        endpoint_id = %transport.endpoint_id_hex(),
        mode = ?config.mode,
        mdns = ?config.mdns,
        data_dir = %data_dir.display(),
        ipc = %ipc_path.display(),
        "arcd listening"
    );

    let loop_ctx = Arc::clone(&ctx);
    let loop_shutdown = Arc::clone(&shutdown_notify);
    let loop_ipc_path = ipc_path.clone();
    let task = tokio::spawn(run_accept_loop(
        instance_lock,
        listener,
        loop_ctx,
        loop_shutdown,
        pumps,
        loop_ipc_path,
    ));

    Ok(StartedDaemon {
        ipc_path,
        data_dir,
        transport,
        store,
        engine,
        identity,
        shutdown_notify,
        ctx,
        task,
    })
}

fn open_and_reconcile_store(
    data_dir: &Path,
    injected_store: Option<Arc<ArcStore>>,
) -> anyhow::Result<(Arc<ArcStore>, BTreeSet<PathBuf>, u64)> {
    let store = if let Some(s) = injected_store {
        s
    } else {
        let db_path = data_dir.join("arc.redb");
        Arc::new(
            ArcStore::open(&db_path)
                .with_context(|| format!("failed to open ArcStore `{}`", db_path.display()))?,
        )
    };

    // Collect custom `out_dir` `.arc-tmp` paths BEFORE reconciliation deletes promoted/orphaned rows.
    let pre_reconcile_dirs = collect_pre_reconcile_tmp_dirs(&store);

    let now_unix = SystemClock.now_unix();
    let reconcile = store
        .reconcile_on_startup(now_unix)
        .context("failed to reconcile ArcStore on startup")?;
    if !reconcile.promoted.is_empty()
        || !reconcile.orphaned.is_empty()
        || !reconcile.resumable.is_empty()
    {
        info!(
            promoted = reconcile.promoted.len(),
            orphaned = reconcile.orphaned.len(),
            resumable = reconcile.resumable.len(),
            "reconciled persistent transfer state on startup"
        );
    }

    Ok((store, pre_reconcile_dirs, now_unix))
}
