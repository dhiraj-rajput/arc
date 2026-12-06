//! Per-connection JSON-RPC 2.0 dispatch, panic isolation, and notification streaming.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use arc_core::{
    ArcEngine, Clock, DISPLAY_WIDTH_CAP, EventSink, HistoryRecord, HistoryStatus, OfferId,
    OutboxItem, ProbeStatus, RealFs, SendOutcomeState, SystemClock, encode_hex, parse_endpoint_id,
};
use arc_ipc::{
    ContactRevokeParams, ContactTrustParams, DaemonServiceParams, DaemonServiceResult, DoctorCheck,
    DoctorCheckStatus, DoctorParams, DoctorResult, EventsReplayParams, EventsReplayResult,
    GetParams, GetResult, HandshakeParams, HistoryEntry, HistoryParams, HistoryResult,
    IncomingFrame, IpcError, IpcLineReader, JSONRPC_VERSION, JsonRpcErrorResponse, JsonRpcId,
    JsonRpcRequest, JsonRpcSuccessResponse, LocalIpcStream, OfferRespondParams, OffersListResult,
    PairConfirmParams, PairJoinParams, PairStartParams, RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS,
    RPC_METHOD_NOT_FOUND, RPC_VERSION_MISMATCH, RecvParams, RecvResult, SendParams, SendResult,
    SendState, ShutdownResult, StatusResult, TransferControlParams, TransferControlResult,
    VerifyParams, VerifyResult, check_handshake, write_json_line,
};
use arc_notify::{NotificationAction, NotificationPayload, NotificationRouter};
use arc_proto::{OfferSummary, Ticket};
use arc_safety::{apply_quarantine, sanitize_display, sanitize_json_text};
use arc_storage::{ArcStore, MAX_HISTORY_ENTRIES};
use arc_transport_iroh::{IrohTransport, NetworkMode};
use serde::Serialize;
use tokio::sync::{Notify, broadcast, mpsc};
use tracing::{debug, error, warn};

use crate::env::resolve_default_downloads_dir;
use crate::events::DaemonEventSink;
use crate::identity::{DaemonIdentityManager, parse_hex_16};
use crate::service::{install_service, uninstall_service};

const MAX_RPC_ERROR_WIDTH: usize = 256;
const MAX_RPC_PATH_WIDTH: usize = 4096;

mod daemon_service;
mod errors;
mod phase5;
mod social;
mod transfer;

use daemon_service::{handle_daemon_install, handle_daemon_uninstall};
use errors::rpc_code;
use phase5::{
    handle_config_get, handle_config_set, handle_contacts_presence, handle_offers_manifest,
    handle_transfers_list,
};
use social::{
    handle_contacts_list, handle_contacts_revoke, handle_contacts_trust, handle_offers_accept,
    handle_offers_decline, handle_offers_list, handle_pair_confirm, handle_pair_join,
    handle_pair_start, handle_pair_status, handle_whoami,
};
pub use transfer::accept_offer_and_quarantine;
pub(crate) use transfer::{deliver_offer, resume_interrupted_downloads};
use transfer::{
    handle_cancel, handle_doctor, handle_get, handle_history, handle_pause, handle_recv,
    handle_resume, handle_send, handle_verify,
};
const REPLY_CHANNEL_CAPACITY: usize = 64;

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
    async fn shutdown_requested(&self) {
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

    fn enter_transfer(&self) -> ActiveTransferGuard<'_> {
        self.active_transfers.fetch_add(1, Ordering::SeqCst);
        ActiveTransferGuard(self)
    }

    fn record_completed_transfer(&self) {
        self.transfers_completed.fetch_add(1, Ordering::SeqCst);
    }
}

struct ActiveTransferGuard<'a>(&'a DaemonContext);

impl Drop for ActiveTransferGuard<'_> {
    fn drop(&mut self) {
        self.0.active_transfers.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Services a single local IPC connection until EOF, fatal framing error, or write failure.
pub async fn handle_connection(stream: LocalIpcStream, ctx: Arc<DaemonContext>) {
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = IpcLineReader::new(read_half);
    let (reply_tx, mut reply_rx) = mpsc::channel::<serde_json::Value>(REPLY_CHANNEL_CAPACITY);
    let mut event_rx = ctx.engine.events().subscribe();

    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                maybe_reply = reply_rx.recv() => {
                    match maybe_reply {
                        Some(msg) => {
                            if let Err(err) = write_json_line(&mut write_half, &msg).await {
                                debug!(error = %err, "IPC client write error; closing writer");
                                break;
                            }
                        }
                        None => break,
                    }
                }
                event_res = event_rx.recv() => {
                    match event_res {
                        Ok(notif) => {
                            if let Err(err) = write_json_line(&mut write_half, &notif).await {
                                debug!(error = %err, "IPC notification write error; closing writer");
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            debug!(skipped, "slow IPC client lagged on progress notifications");
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });

    let mut pending_workers = Vec::new();

    loop {
        let frame = tokio::select! {
            biased;
            () = ctx.shutdown_requested() => break,
            frame = reader.next_frame() => frame,
        };
        match frame {
            Ok(None) => break,
            Ok(Some(IncomingFrame::MalformedStrike { reply, strikes })) => {
                debug!(strikes, "malformed JSON-RPC strike on IPC connection");
                if let Ok(val) = serde_json::to_value(reply)
                    && reply_tx.send(val).await.is_err()
                {
                    break;
                }
            }
            Ok(Some(IncomingFrame::FatalMalformed { reply, strikes })) => {
                warn!(
                    strikes,
                    "disconnecting IPC client after exceeding malformed JSON strike cap"
                );
                if let Ok(val) = serde_json::to_value(reply) {
                    let _ = reply_tx.send(val).await;
                }
                break;
            }
            Ok(Some(IncomingFrame::Request(req))) => {
                let supervisor = spawn_request(Arc::clone(&ctx), reply_tx.clone(), req);
                pending_workers.retain(|h: &tokio::task::JoinHandle<()>| !h.is_finished());
                pending_workers.push(supervisor);
            }
            Err(err) => {
                debug!(error = %err, "IPC reader terminated");
                break;
            }
        }
    }

    for handle in pending_workers {
        let _ = handle.await;
    }
    drop(reply_tx);
    let _ = writer_task.await;
}

/// Runs one request on its own task so a panic is contained without killing `arcd` (§3.8).
fn spawn_request(
    ctx: Arc<DaemonContext>,
    reply: mpsc::Sender<serde_json::Value>,
    req: JsonRpcRequest<serde_json::Value>,
) -> tokio::task::JoinHandle<()> {
    let req_id = req.id.clone();
    tokio::spawn(async move {
        let inner = tokio::spawn(async move { dispatch_request(&ctx, req).await });
        let response = match inner.await {
            Ok(val) => val,
            Err(join_err) => {
                error!(error = %join_err, "isolated RPC request task panicked or failed");
                serde_json::to_value(JsonRpcErrorResponse::new(
                    Some(req_id),
                    RPC_INTERNAL_ERROR,
                    "internal daemon error",
                    None,
                ))
                .unwrap_or(serde_json::Value::Null)
            }
        };
        if !response.is_null() {
            let _ = reply.send(response).await;
        }
    })
}

async fn dispatch_request(
    ctx: &Arc<DaemonContext>,
    req: JsonRpcRequest<serde_json::Value>,
) -> serde_json::Value {
    let id = req.id;
    let params = req.params.unwrap_or(serde_json::Value::Null);

    match req.method.as_str() {
        "handshake" => handle_handshake(ctx, id, params),
        "status" => handle_status(ctx, id),
        "doctor" => handle_doctor(ctx, id, params).await,
        "send" => handle_send(ctx, id, params).await,
        "get" => handle_get(ctx, id, params).await,
        "recv" => handle_recv(ctx, id, params).await,
        "verify" => handle_verify(ctx, id, params).await,
        "history" => handle_history(ctx, id, params),
        "cancel" => handle_cancel(ctx, id, params).await,
        "pause" => handle_pause(ctx, id, params),
        "resume" => handle_resume(ctx, id, params),
        "identity.whoami" => handle_whoami(ctx, id),
        "pair.start" => handle_pair_start(ctx, id, params),
        "pair.status" => handle_pair_status(ctx, id),
        "pair.join" => handle_pair_join(ctx, id, params).await,
        "pair.confirm" => handle_pair_confirm(ctx, id, params).await,
        "contacts.list" => handle_contacts_list(ctx, id),
        "contacts.trust" => handle_contacts_trust(ctx, id, params),
        "contacts.revoke" => handle_contacts_revoke(ctx, id, params),
        "offers.list" => handle_offers_list(ctx, id),
        "offers.manifest" => handle_offers_manifest(ctx, id, params),
        "transfers.list" => handle_transfers_list(ctx, id),
        "config.get" => handle_config_get(ctx, id, params),
        "config.set" => handle_config_set(ctx, id, params),
        "contacts.presence" => handle_contacts_presence(ctx, id, params).await,
        "offers.accept" => handle_offers_accept(ctx, id, params).await,
        "offers.decline" => handle_offers_decline(ctx, id, params).await,
        "daemon.install" => handle_daemon_install(ctx, id, params),
        "daemon.uninstall" => handle_daemon_uninstall(id, params),
        "events.replay" => handle_events_replay(ctx, id, params),
        "shutdown" | "stop" => {
            let resp = ok_response(id, ShutdownResult { stopping: true });
            ctx.request_shutdown();
            resp
        }
        other => err_response(
            Some(id),
            RPC_METHOD_NOT_FOUND,
            &format!("method not found: {other}"),
        ),
    }
}

fn handle_handshake(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: HandshakeParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid handshake params: {err}"),
            );
        }
    };

    let caps = vec![
        "send".to_owned(),
        "get".to_owned(),
        "recv".to_owned(),
        "verify".to_owned(),
        "history".to_owned(),
        "pause".to_owned(),
        "resume".to_owned(),
        "cancel".to_owned(),
        "doctor".to_owned(),
        "status".to_owned(),
        "shutdown".to_owned(),
        "route-events".to_owned(),
        "whoami".to_owned(),
        "pair".to_owned(),
        "contacts".to_owned(),
        "offers".to_owned(),
        "daemon-service".to_owned(),
        "events-replay".to_owned(),
        ctx.network_mode_label().to_owned(),
    ];

    match check_handshake(&parsed, env!("CARGO_PKG_VERSION"), caps) {
        Ok(handshake) => ok_response(id, handshake),
        Err(IpcError::VersionMismatch { .. } | IpcError::Io(_)) => err_response(
            Some(id),
            RPC_VERSION_MISMATCH,
            &format!(
                "client version {} (proto v{}) incompatible with daemon {} (proto v{})",
                parsed.client_version,
                parsed.protocol_version,
                env!("CARGO_PKG_VERSION"),
                arc_ipc::IPC_PROTOCOL_VERSION
            ),
        ),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

fn handle_status(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    ok_response(
        id,
        StatusResult {
            running: !ctx.is_shutting_down(),
            pid: Some(std::process::id()),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            uptime_secs: ctx.started_at.elapsed().as_secs(),
            active_transfers: ctx.active_transfers.load(Ordering::SeqCst),
            network_mode: Some(ctx.network_mode_label().to_owned()),
        },
    )
}

/// A running daemon has one network setup, so per-request flags can only assert it.
fn validate_mode_flags(
    ctx: &DaemonContext,
    lan_only: Option<bool>,
    force_relay: Option<bool>,
    relay_url: Option<&str>,
) -> Result<(), &'static str> {
    if lan_only == Some(true) && force_relay == Some(true) {
        return Err("cannot combine --lan-only and --force-relay");
    }
    if force_relay == Some(true) && ctx.mode != NetworkMode::ForceRelay {
        return Err(
            "daemon is not in --force-relay mode; run `arc daemon stop`, then `arc daemon start --force-relay`",
        );
    }
    if lan_only == Some(true) && ctx.mode != NetworkMode::LanOnly {
        return Err(
            "daemon is not in --lan-only mode; run `arc daemon stop`, then `arc daemon start --lan-only`",
        );
    }
    if let Some(url) = relay_url
        && !ctx
            .transport
            .relay_urls()
            .iter()
            .any(|known| known.trim_end_matches('/') == url.trim_end_matches('/'))
    {
        return Err(
            "daemon is not using that relay; run `arc daemon stop`, then `arc daemon start --relay-url <url>`",
        );
    }
    Ok(())
}

fn ok_response<T: Serialize>(id: JsonRpcId, result: T) -> serde_json::Value {
    serde_json::to_value(JsonRpcSuccessResponse {
        jsonrpc: JSONRPC_VERSION.to_owned(),
        id,
        result,
    })
    .unwrap_or(serde_json::Value::Null)
}

fn core_error_response(id: JsonRpcId, err: &arc_core::CoreError) -> serde_json::Value {
    err_response(Some(id), rpc_code(err), &err.to_string())
}

fn err_response(id: Option<JsonRpcId>, code: i32, message: &str) -> serde_json::Value {
    let safe_msg = sanitize_json_text(message, MAX_RPC_ERROR_WIDTH);
    serde_json::to_value(JsonRpcErrorResponse::new(id, code, safe_msg, None))
        .unwrap_or(serde_json::Value::Null)
}

fn handle_events_replay(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: EventsReplayParams = if params.is_null() {
        EventsReplayParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return err_response(
                    Some(id),
                    RPC_INVALID_PARAMS,
                    &format!("invalid events.replay params: {err}"),
                );
            }
        }
    };
    let (latest_seq, events) = ctx
        .engine
        .events()
        .replay_since(parsed.since_seq.unwrap_or(0));
    ok_response(id, EventsReplayResult { latest_seq, events })
}
