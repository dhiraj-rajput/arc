//! `arcd` daemon library wiring `arc-core`, `arc-safety`, `arc-storage`, `arc-ipc`, and `arc-transport-iroh`.

pub mod cli;
pub mod env;
pub mod events;
pub mod identity;
pub mod rpc;
pub mod service;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use arc_core::{ArcEngine, Clock, Fs, PolicyDecision, RealFs, SystemClock, encode_hex};
use arc_ipc::{InstanceLock, LocalIpcListener, resolve_ipc_endpoint};
use arc_notify::{DesktopNotifier, NotificationPayload, NotificationRouter, TerminalBellNotifier};
use arc_proto::{OfferReplyKind, WireMessage};
use arc_storage::{ArcStore, PersistedPendingOffer, janitor_clean_tmp};
use arc_transport_iroh::{IrohConfig, IrohTransport, MdnsMode, NetworkMode};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

use crate::cli::CliOptions;
use crate::env::{enforce_root_and_dir_policy, resolve_data_dir, resolve_default_downloads_dir};
use crate::events::DaemonEventSink;
use crate::identity::DaemonIdentityManager;
use crate::rpc::{DaemonContext, DaemonEngine, accept_offer_and_quarantine, handle_connection};

const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const TMP_JANITOR_MAX_AGE_SECS: u64 = 86_400;

/// Runtime configuration for starting an `arcd` instance.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// Network reachability mode (`LanOnly`, `Hybrid`, or `ForceRelay`).
    pub mode: NetworkMode,
    /// Optional custom relay server URLs.
    pub relay_urls: Vec<String>,
    /// Optional explicit data directory override.
    pub data_dir: Option<PathBuf>,
    /// Optional explicit IPC socket / named pipe path override.
    pub ipc_path: Option<PathBuf>,
    /// mDNS discovery and announcement mode.
    pub mdns: MdnsMode,
    /// Bind only `127.0.0.1:0` (useful for deterministic loopback tests).
    pub loopback_only: bool,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            mode: NetworkMode::Hybrid,
            relay_urls: Vec::new(),
            data_dir: None,
            ipc_path: None,
            mdns: MdnsMode::Advertise,
            loopback_only: false,
        }
    }
}

impl From<CliOptions> for DaemonConfig {
    fn from(opts: CliOptions) -> Self {
        let mode = if opts.force_relay {
            NetworkMode::ForceRelay
        } else if opts.lan_only {
            NetworkMode::LanOnly
        } else {
            NetworkMode::Hybrid
        };
        Self {
            mode,
            relay_urls: opts.relay_urls,
            data_dir: opts.data_dir,
            ipc_path: opts.ipc_path,
            mdns: if mode == NetworkMode::ForceRelay {
                MdnsMode::Off
            } else if opts.advertise {
                MdnsMode::Advertise
            } else {
                MdnsMode::ListenOnly
            },
            loopback_only: false,
        }
    }
}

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
    shutdown_notify: Arc<Notify>,
    ctx: Arc<DaemonContext>,
    task: JoinHandle<anyhow::Result<()>>,
}

impl StartedDaemon {
    /// Requests graceful shutdown without waiting for task completion.
    pub fn trigger_shutdown(&self) {
        self.ctx.request_shutdown();
        self.shutdown_notify.notify_waiters();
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

/// Starts `arcd` using an explicitly injected [`ArcStore`] (for deterministic tests),
/// or opens `data_dir.join("arc.redb")` when `injected_store` is `None`.
pub async fn start_daemon_with_store(
    config: DaemonConfig,
    injected_store: Option<Arc<ArcStore>>,
) -> anyhow::Result<StartedDaemon> {
    let data_dir = resolve_data_dir(config.data_dir.as_deref())?;
    enforce_root_and_dir_policy(&data_dir)?;

    let ipc_path = match config.ipc_path {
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

    let mut iroh_cfg = match config.mode {
        NetworkMode::LanOnly => IrohConfig::lan_only(&data_dir),
        NetworkMode::Hybrid => IrohConfig::hybrid(&data_dir),
        NetworkMode::ForceRelay => IrohConfig::force_relay(&data_dir),
    }
    .with_relay_urls(config.relay_urls)
    .with_secret_key(identity.device_secret_bytes());
    iroh_cfg.mdns = config.mdns;
    iroh_cfg.loopback_only = config.loopback_only;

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
    };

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

fn spawn_wire_pump(ctx: &Arc<DaemonContext>, shutdown_notify: &Arc<Notify>) -> JoinHandle<()> {
    let wire_rx = ctx.transport.take_wire_receiver();
    let wire_ctx = Arc::clone(ctx);
    let wire_shutdown = Arc::clone(shutdown_notify);
    tokio::spawn(async move {
        if let Some(mut rx) = wire_rx {
            loop {
                let notified = wire_shutdown.notified();
                tokio::pin!(notified);
                if wire_ctx.is_shutting_down() {
                    break;
                }
                tokio::select! {
                    maybe_msg = rx.recv() => {
                        match maybe_msg {
                            Some((from, msg)) => {
                                handle_incoming_wire_message(&wire_ctx, from, msg).await;
                            }
                            None => break,
                        }
                    }
                    () = &mut notified => break,
                }
            }
        }
    })
}

struct BackgroundPumps {
    wire: JoinHandle<()>,
    route: JoinHandle<()>,
    outbox: JoinHandle<()>,
}

async fn handle_incoming_wire_message(
    ctx: &Arc<DaemonContext>,
    from: arc_core::EndpointId,
    msg: WireMessage,
) {
    let now_unix = SystemClock.now_unix();
    if ctx
        .identity
        .handle_pairing_wire(&ctx.transport, &ctx.store, from, &msg, now_unix)
        .await
    {
        return;
    }

    if let WireMessage::Offer(ref summary) = msg {
        handle_inbound_offer(ctx, from, summary, now_unix).await;
        return;
    }

    if let Err(err) = ctx.engine.handle_wire_message(from, msg) {
        warn!(error = %err, "rejected incoming control-plane wire message");
    }
}

async fn send_offer_decline(
    ctx: &Arc<DaemonContext>,
    from: arc_core::EndpointId,
    offer_id: [u8; 16],
    reason: String,
) {
    let reply = WireMessage::OfferReply {
        offer_id,
        kind: OfferReplyKind::Decline { reason },
    };
    let _ = ctx.transport.send_wire_direct(from, reply).await;
}

fn accept_engine_offer(
    ctx: &Arc<DaemonContext>,
    from: arc_core::EndpointId,
    summary: &arc_proto::OfferSummary,
) -> bool {
    if let Err(err) = ctx
        .engine
        .handle_wire_message(from, WireMessage::Offer(summary.clone()))
    {
        warn!(error = %err, "rejected inbound offer");
        return false;
    }
    true
}

async fn handle_inbound_offer(
    ctx: &Arc<DaemonContext>,
    from: arc_core::EndpointId,
    summary: &arc_proto::OfferSummary,
    now_unix: u64,
) {
    let dl_dir = resolve_default_downloads_dir(&ctx.data_dir);
    let available = RealFs.available_space(&dl_dir).unwrap_or(u64::MAX);
    let pending = ctx.engine.pending_offers();
    let pending_from_peer = pending.iter().filter(|r| r.peer == from).count();
    let (decision, sender_label, _fully_trusted) = ctx.identity.evaluate_inbound_offer(
        from,
        summary,
        pending.len(),
        pending_from_peer,
        available,
        now_unix,
    );

    match decision {
        PolicyDecision::DropSilent => {
            debug!(peer = %encode_hex(&from[..8]), "dropped offer from blocked/revoked peer");
        }
        PolicyDecision::RejectRateLimited => {
            send_offer_decline(
                ctx,
                from,
                summary.offer_id,
                "rate limit exceeded".to_owned(),
            )
            .await;
        }
        PolicyDecision::RejectOverCap { reason } => {
            send_offer_decline(ctx, from, summary.offer_id, reason).await;
        }
        PolicyDecision::AutoAcceptInsufficientSpace {
            required,
            available: avail,
        } => {
            let msg =
                format!("insufficient disk space for auto-accept: need {required}, have {avail}");
            let payload =
                NotificationPayload::transfer_failed(&encode_hex(&summary.offer_id), &msg);
            let _ = ctx.notifier.dispatch(&payload).await;
        }
        PolicyDecision::AutoAccept {
            dest_dir,
            fully_trusted: auto_ft,
        } if accept_engine_offer(ctx, from, summary) => {
            let out = dest_dir.map_or(dl_dir, PathBuf::from);
            let offer_id = summary.offer_id;
            let auto_ctx = Arc::clone(ctx);
            tokio::spawn(async move {
                if let Err(err) =
                    accept_offer_and_quarantine(&auto_ctx, offer_id, out, None, Some(auto_ft)).await
                {
                    warn!(error = %err, "auto-accept offer download failed");
                }
            });
        }
        PolicyDecision::QueueSilent if accept_engine_offer(ctx, from, summary) => {
            persist_inbound_offer(&ctx.store, from, summary, "queued", now_unix);
        }
        PolicyDecision::PendingNotify if accept_engine_offer(ctx, from, summary) => {
            persist_inbound_offer(&ctx.store, from, summary, "pending", now_unix);
            if let Some(rec) = ctx.engine.get_offer(&summary.offer_id) {
                ctx.engine
                    .events()
                    .emit_offer_received(ctx.identity.format_offer_item(&rec));
            }
            let payload = NotificationPayload::incoming_offer(
                summary.offer_id,
                &sender_label,
                summary.file_count,
                summary.total_bytes,
                &summary.top_names,
                summary.note.as_deref(),
            );
            let _ = ctx.notifier.dispatch(&payload).await;
        }
        PolicyDecision::AutoAccept { .. }
        | PolicyDecision::QueueSilent
        | PolicyDecision::PendingNotify => {}
    }
}

fn persist_inbound_offer(
    store: &ArcStore,
    from: arc_core::EndpointId,
    summary: &arc_proto::OfferSummary,
    state: &str,
    now_unix: u64,
) {
    let rec = PersistedPendingOffer {
        offer_id: summary.offer_id,
        from_endpoint: from,
        from_identity: None,
        root_hash: summary.root_hash,
        file_count: summary.file_count,
        total_bytes: summary.total_bytes,
        top_names: summary.top_names.clone(),
        note: summary.note.clone(),
        state: state.to_owned(),
        created_at_unix: now_unix,
        expires_at_unix: summary.expires_at_unix,
    };
    if let Err(err) = store.upsert_pending_offer(&rec) {
        warn!(error = %err, "failed persisting pending offer");
    }
}

fn spawn_outbox_pump(ctx: &Arc<DaemonContext>, shutdown_notify: &Arc<Notify>) -> JoinHandle<()> {
    let outbox_ctx = Arc::clone(ctx);
    let outbox_shutdown = Arc::clone(shutdown_notify);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            let notified = outbox_shutdown.notified();
            tokio::pin!(notified);
            if outbox_ctx.is_shutting_down() {
                break;
            }
            tokio::select! {
                _ = interval.tick() => {
                    let now_unix = SystemClock.now_unix();
                    let due = outbox_ctx.identity.due_outbox_items(now_unix);
                    for item in due {
                        let mut delivered = false;
                        for ep in &item.target_endpoints {
                            if outbox_ctx
                                .transport
                                .send_wire_direct(*ep, WireMessage::Offer(item.summary.clone()))
                                .await
                                .is_ok()
                            {
                                outbox_ctx
                                    .identity
                                    .mark_outbox_delivered(&outbox_ctx.store, &item.summary.offer_id);
                                delivered = true;
                                break;
                            }
                        }
                        if !delivered {
                            outbox_ctx.identity.mark_outbox_retry_failed(
                                &outbox_ctx.store,
                                &item.summary.offer_id,
                                now_unix,
                            );
                        }
                    }
                }
                () = &mut notified => break,
            }
        }
    })
}

fn spawn_route_pump(
    ctx: &Arc<DaemonContext>,
    transport: &IrohTransport,
    engine: &Arc<DaemonEngine>,
    shutdown_notify: &Arc<Notify>,
) -> JoinHandle<()> {
    let mut rx = transport.subscribe_route_changes();
    let route_ctx = Arc::clone(ctx);
    let route_engine = Arc::clone(engine);
    let route_shutdown = Arc::clone(shutdown_notify);
    tokio::spawn(async move {
        loop {
            let notified = route_shutdown.notified();
            tokio::pin!(notified);
            if route_ctx.is_shutting_down() {
                break;
            }
            tokio::select! {
                res = rx.recv() => {
                    match res {
                        Ok(transition) => {
                            route_engine.events().emit_route_changed(&transition);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                () = &mut notified => break,
            }
        }
    })
}

async fn run_accept_loop(
    instance_lock: InstanceLock,
    mut listener: LocalIpcListener,
    loop_ctx: Arc<DaemonContext>,
    loop_shutdown: Arc<Notify>,
    pumps: BackgroundPumps,
    loop_ipc_path: PathBuf,
) -> anyhow::Result<()> {
    let _lock = instance_lock;
    let mut conn_tasks: Vec<JoinHandle<()>> = Vec::new();

    loop {
        let notified = loop_shutdown.notified();
        tokio::pin!(notified);
        if loop_ctx.is_shutting_down() {
            break;
        }
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok(stream) => {
                        let conn_ctx = Arc::clone(&loop_ctx);
                        let handle = tokio::spawn(async move {
                            handle_connection(stream, conn_ctx).await;
                        });
                        conn_tasks.retain(|h| !h.is_finished());
                        conn_tasks.push(handle);
                    }
                    Err(err) => {
                        error!(error = %err, "IPC accept error");
                    }
                }
            }
            () = &mut notified => {
                debug!("daemon loop received shutdown signal");
                break;
            }
        }
    }

    // Wait briefly for in-flight IPC connection handlers to finish writing final replies.
    let _ = tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
        for handle in conn_tasks {
            let _ = handle.await;
        }
    })
    .await;

    loop_shutdown.notify_waiters();
    pumps.wire.abort();
    pumps.route.abort();
    pumps.outbox.abort();
    let _ = pumps.wire.await;
    let _ = pumps.route.await;
    let _ = pumps.outbox.await;

    if let Err(err) = loop_ctx.transport.shutdown().await {
        warn!(error = %err, "IrohTransport shutdown error");
    }

    #[cfg(unix)]
    {
        if let Err(err) = std::fs::remove_file(&loop_ipc_path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            debug!(error = %err, path = %loop_ipc_path.display(), "failed removing IPC socket on exit");
        }
    }
    #[cfg(not(unix))]
    {
        let _ = &loop_ipc_path;
    }

    Ok(())
}

/// Runs `arcd` until `SIGINT`, `SIGTERM`, or an IPC `shutdown` request triggers graceful teardown.
pub async fn run_daemon(config: DaemonConfig) -> anyhow::Result<()> {
    let started = start_daemon(config).await?;
    let sig_notify = Arc::clone(&started.shutdown_notify);
    let sig_ctx = Arc::clone(&started.ctx);

    let signal_task = tokio::spawn(async move {
        wait_for_termination_signal().await;
        info!("termination signal received; shutting down arcd gracefully");
        sig_ctx.request_shutdown();
        sig_notify.notify_waiters();
    });

    let res = started.task.await.context("daemon main task failed")?;
    signal_task.abort();
    res
}

async fn wait_for_termination_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let sigterm = signal(SignalKind::terminate());
        match sigterm {
            Ok(mut term_stream) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term_stream.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
