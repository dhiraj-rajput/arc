//! Brings up the store, identity, transport, engine and IPC listener.

use super::{
    BackgroundPumps, DaemonConfig, TMP_JANITOR_MAX_AGE_SECS, run_accept_loop, spawn_outbox_pump,
    spawn_route_pump, spawn_upload_pump, spawn_wire_pump,
};
use crate::env::{enforce_root_and_dir_policy, resolve_data_dir, resolve_default_downloads_dir};
use crate::events::DaemonEventSink;
use crate::identity::DaemonIdentityManager;
use crate::rpc::{DaemonContext, DaemonEngine};
use anyhow::Context;
use arc_core::{ArcEngine, Clock, RealFs, SystemClock};
use arc_ipc::{InstanceLock, LocalIpcListener, resolve_ipc_endpoint};
use arc_notify::{DesktopNotifier, NotificationRouter, TerminalBellNotifier};
use arc_storage::{ArcStore, janitor_clean_tmp};
use arc_transport_iroh::{IrohConfig, IrohTransport, NetworkMode};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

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
    iroh_cfg
}

/// Starts `arcd` using an explicitly injected [`ArcStore`] (for deterministic tests),
/// or opens `data_dir.join("arc.redb")` when `injected_store` is `None`.
pub async fn start_daemon_with_store(
    config: DaemonConfig,
    injected_store: Option<Arc<ArcStore>>,
) -> anyhow::Result<StartedDaemon> {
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

    let (store, now_unix) = open_and_reconcile_store(&data_dir, injected_store)?;
    run_startup_tmp_janitor(&store, &data_dir, now_unix);
    let identity = DaemonIdentityManager::load_or_init(&data_dir, &store)?;

    let listener = LocalIpcListener::bind(&ipc_path)
        .await
        .with_context(|| format!("failed to bind IPC endpoint `{}`", ipc_path.display()))?;

    let iroh_cfg = build_iroh_config(&config, &data_dir, identity.device_secret_bytes());

    let transport = IrohTransport::bind_with_store(iroh_cfg, Arc::clone(&store))
        .await
        .context("failed to bind IrohTransport")?;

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
    data_dir: &std::path::Path,
    injected_store: Option<Arc<ArcStore>>,
) -> anyhow::Result<(Arc<ArcStore>, u64)> {
    let store = if let Some(s) = injected_store {
        s
    } else {
        let db_path = data_dir.join("arc.redb");
        Arc::new(
            ArcStore::open(&db_path)
                .with_context(|| format!("failed to open ArcStore `{}`", db_path.display()))?,
        )
    };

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

    Ok((store, now_unix))
}

fn run_startup_tmp_janitor(store: &ArcStore, data_dir: &std::path::Path, now_unix: u64) {
    let resumes = match store.list_resumes() {
        Ok(list) => list,
        Err(err) => {
            warn!(error = %err, "failed to list resumable transfers for startup janitor");
            Vec::new()
        }
    };

    let active_temps: Vec<PathBuf> = resumes.iter().map(|r| r.temp_path.clone()).collect();
    let mut tmp_dirs = BTreeSet::new();
    tmp_dirs.insert(data_dir.join(".arc-tmp"));
    tmp_dirs.insert(resolve_default_downloads_dir(data_dir).join(".arc-tmp"));
    for temp in &active_temps {
        if let Some(parent) = temp.parent() {
            tmp_dirs.insert(parent.to_path_buf());
        }
    }

    for tmp_dir in tmp_dirs {
        match janitor_clean_tmp(&tmp_dir, &active_temps, TMP_JANITOR_MAX_AGE_SECS, now_unix) {
            Ok(removed) if !removed.is_empty() => {
                debug!(
                    dir = %tmp_dir.display(),
                    removed = removed.len(),
                    "janitor removed stale .partial temp files"
                );
            }
            Ok(_) => {}
            Err(err) => {
                warn!(
                    dir = %tmp_dir.display(),
                    error = %err,
                    "startup .arc-tmp janitor failed"
                );
            }
        }
    }
}
