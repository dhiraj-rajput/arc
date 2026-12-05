//! Per-connection JSON-RPC 2.0 dispatch, panic isolation, and notification streaming.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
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
use arc_proto::{MAX_TOP_NAMES, OfferSummary, Ticket};
use arc_safety::{apply_quarantine, sanitize_display, sanitize_json_text, scan_sender_path};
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
        }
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
        match reader.next_frame().await {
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
                let req_id = req.id.clone();
                let worker_ctx = Arc::clone(&ctx);
                let worker_reply = reply_tx.clone();

                // Isolate each request handler so panics are caught without killing `arcd` (§3.8).
                let supervisor = tokio::spawn(async move {
                    let inner_handle =
                        tokio::spawn(async move { dispatch_request(&worker_ctx, req).await });
                    let response_val = match inner_handle.await {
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
                    if !response_val.is_null() {
                        let _ = worker_reply.send(response_val).await;
                    }
                });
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
        "pause" => handle_pause(ctx, id, params),
        "resume" => handle_resume(ctx, id, params),
        "identity.whoami" => handle_whoami(ctx, id),
        "pair.start" => handle_pair_start(ctx, id, params),
        "pair.join" => handle_pair_join(ctx, id, params).await,
        "pair.confirm" => handle_pair_confirm(ctx, id, params).await,
        "contacts.list" => handle_contacts_list(ctx, id),
        "contacts.trust" => handle_contacts_trust(ctx, id, params),
        "contacts.revoke" => handle_contacts_revoke(ctx, id, params),
        "offers.list" => handle_offers_list(ctx, id),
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

async fn handle_doctor(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: DoctorParams = if params.is_null() {
        DoctorParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return err_response(
                    Some(id),
                    RPC_INVALID_PARAMS,
                    &format!("invalid doctor params: {err}"),
                );
            }
        }
    };

    let test_peer = match parsed.peer.as_deref() {
        Some(raw) => match parse_endpoint_id(raw) {
            Ok(eid) => Some(eid),
            Err(err) => return err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
        },
        None => None,
    };

    let probes = ctx.transport.doctor_probe_with_peer(test_peer).await;
    let mut ok = true;
    let checks = probes
        .into_iter()
        .map(|p| {
            let status = match p.status {
                ProbeStatus::Ok => DoctorCheckStatus::Ok,
                ProbeStatus::Warn => DoctorCheckStatus::Warn,
                ProbeStatus::Fail => {
                    ok = false;
                    DoctorCheckStatus::Fail
                }
            };
            DoctorCheck {
                name: p.name,
                status,
                detail: sanitize_json_text(&p.detail, MAX_RPC_ERROR_WIDTH),
            }
        })
        .collect();
    ok_response(id, DoctorResult { ok, checks })
}

async fn handle_send(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: SendParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid send params: {err}"),
            );
        }
    };

    let resolved_target = match parsed.to.as_deref() {
        Some(raw) => match ctx.identity.resolve_send_target(raw) {
            Ok(target) => Some(target),
            Err(err) => return err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
        },
        None => None,
    };
    let to_id = resolved_target
        .as_ref()
        .and_then(|t| t.endpoints.first().copied());

    if let Err(msg) = validate_mode_flags(ctx, parsed.lan_only, parsed.force_relay) {
        return err_response(Some(id), RPC_INVALID_PARAMS, msg);
    }

    let paths: Vec<PathBuf> = parsed.paths.into_iter().map(PathBuf::from).collect();
    let lan_only = parsed.lan_only.unwrap_or(ctx.mode == NetworkMode::LanOnly);
    let _guard = ctx.enter_transfer();
    let _ = parsed.approve;

    match ctx
        .engine
        .send(&paths, to_id, parsed.note.as_deref(), lan_only)
        .await
    {
        Ok(outcome) => {
            let now = SystemClock.now_unix();
            if let Some(peer) = to_id
                && let Some(tel) = ctx.transport.peer_path_telemetry(peer).await
            {
                ctx.engine.events().set_transfer_route(
                    &outcome.transfer_id,
                    Some(tel.route),
                    tel.rtt_ms,
                );
            }

            record_send_history(ctx, &outcome, &paths, parsed.to.as_deref(), now);

            let state = match outcome.state {
                SendOutcomeState::Completed => SendState::Completed,
                SendOutcomeState::Queued => SendState::Queued,
                SendOutcomeState::Declined => SendState::Declined,
            };
            ok_response(
                id,
                SendResult {
                    transfer_id: outcome.transfer_id,
                    ticket: outcome.ticket,
                    state,
                },
            )
        }
        Err(err) => {
            if let Some(target) = resolved_target
                && let Some(id_pub) = target.identity_pub
                && !lan_only
                && let Ok(queued) = queue_offline_contact_offer(
                    ctx,
                    id_pub,
                    target.endpoints,
                    &paths,
                    parsed.note.as_deref(),
                )
            {
                return ok_response(id, queued);
            }
            err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string())
        }
    }
}

fn record_send_history(
    ctx: &DaemonContext,
    outcome: &arc_core::SendOutcome,
    paths: &[PathBuf],
    to_peer: Option<&str>,
    now_unix: u64,
) {
    let (root_hash, total_bytes, file_name, peer_ref) = if let Some(ticket_str) = &outcome.ticket
        && let Ok(ticket) = Ticket::decode(ticket_str, now_unix)
    {
        (
            ticket.root_hash,
            ticket.total_bytes,
            sanitize_display(&ticket.file_name, DISPLAY_WIDTH_CAP),
            format!("send:{ticket_str}"),
        )
    } else {
        let total = ctx
            .engine
            .transfer_snapshot(&outcome.transfer_id)
            .map_or(0, |s| s.total_bytes);
        let name = paths
            .first()
            .and_then(|p| p.file_name())
            .map_or_else(|| "share".to_owned(), |n| n.to_string_lossy().into_owned());
        (
            [0u8; 32],
            total,
            sanitize_display(&name, DISPLAY_WIDTH_CAP),
            format!("send:{}", to_peer.unwrap_or("peer")),
        )
    };

    let status = match outcome.state {
        SendOutcomeState::Declined => HistoryStatus::Failed,
        SendOutcomeState::Completed | SendOutcomeState::Queued => HistoryStatus::Completed,
    };

    let record = HistoryRecord {
        transfer_id: outcome.transfer_id.clone(),
        peer_id: peer_ref,
        file_name,
        dest_path: paths.first().cloned().unwrap_or_default(),
        total_bytes,
        root_hash,
        status,
        completed_at_unix: now_unix,
        error_reason: None,
    };
    if let Err(err) = ctx.store.append_history(&record, now_unix) {
        warn!(error = %err, transfer_id = %outcome.transfer_id, "failed to append send history");
    }
}

async fn handle_get(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: GetParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid get params: {err}"),
            );
        }
    };

    if let Err(msg) = validate_mode_flags(ctx, parsed.lan_only, parsed.force_relay) {
        return err_response(Some(id), RPC_INVALID_PARAMS, msg);
    }

    let out_dir = parsed.out_dir.map_or_else(
        || resolve_default_downloads_dir(&ctx.data_dir),
        PathBuf::from,
    );
    let _guard = ctx.enter_transfer();
    let now = SystemClock.now_unix();

    if let Ok(ticket) = Ticket::decode(&parsed.ticket, now) {
        let transfer_id = encode_hex(&ticket.root_hash[..16]);
        ctx.engine.events().register_transfer_meta(
            &transfer_id,
            Some(ticket.endpoint_id),
            None,
            None,
            1,
        );

        // `D18`: satisfy from verified local history without touching the network when possible.
        if let Ok(Some(dedup_dest)) = ctx.engine.check_local_dedup(ticket.root_hash, &out_dir)
            && std::fs::metadata(&dedup_dest).map_or(0, |m| m.len()) == ticket.total_bytes
        {
            let record = HistoryRecord {
                transfer_id: transfer_id.clone(),
                peer_id: encode_hex(&ticket.endpoint_id),
                file_name: sanitize_display(&ticket.file_name, DISPLAY_WIDTH_CAP),
                dest_path: dedup_dest,
                total_bytes: ticket.total_bytes,
                root_hash: ticket.root_hash,
                status: HistoryStatus::Completed,
                completed_at_unix: now,
                error_reason: None,
            };
            if let Err(err) = ctx.store.append_history(&record, now) {
                warn!(error = %err, %transfer_id, "failed to append dedup get history");
            }
            ctx.engine.events().emit_progress_update(
                &transfer_id,
                "complete",
                ticket.total_bytes,
                ticket.total_bytes,
                1,
                1,
                Some("local · dedup".to_owned()),
                Some(0),
            );
            ctx.engine
                .events()
                .emit(arc_core::CoreEvent::TransferComplete {
                    transfer_id: transfer_id.clone(),
                    files_received: 1,
                    bytes_received: ticket.total_bytes,
                });
            ctx.record_completed_transfer();
            return ok_response(
                id,
                GetResult {
                    transfer_id,
                    out_dir: out_dir.to_string_lossy().into_owned(),
                    files_received: 1,
                    bytes_received: ticket.total_bytes,
                },
            );
        }
    }

    match ctx.engine.get_by_ticket(&parsed.ticket, &out_dir).await {
        Ok(outcome) => {
            ctx.record_completed_transfer();
            apply_quarantine_for_latest_history(ctx, &outcome.transfer_id, "ticket", false);
            ok_response(
                id,
                GetResult {
                    transfer_id: outcome.transfer_id,
                    out_dir: outcome.out_dir.to_string_lossy().into_owned(),
                    files_received: outcome.files_received,
                    bytes_received: outcome.bytes_received,
                },
            )
        }
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

async fn handle_recv(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: RecvParams = if params.is_null() {
        RecvParams {
            out_dir: None,
            auto: None,
        }
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return err_response(
                    Some(id),
                    RPC_INVALID_PARAMS,
                    &format!("invalid recv params: {err}"),
                );
            }
        }
    };

    let out_dir = parsed.out_dir.map_or_else(
        || resolve_default_downloads_dir(&ctx.data_dir),
        PathBuf::from,
    );

    if parsed.auto.unwrap_or(false) {
        let pending = ctx.engine.pending_offers();
        for offer in pending {
            let _guard = ctx.enter_transfer();
            let transfer_id = encode_hex(&offer.summary.offer_id);
            ctx.engine.events().register_transfer_meta(
                &transfer_id,
                Some(offer.peer),
                None,
                None,
                offer.summary.file_count.max(1),
            );
            if ctx
                .engine
                .accept_offer(offer.summary.offer_id, None, &out_dir)
                .await
                .is_ok()
            {
                ctx.record_completed_transfer();
            }
        }
    }

    ok_response(
        id,
        RecvResult {
            active: !ctx.is_shutting_down(),
            transfers_completed: ctx.transfers_completed.load(Ordering::SeqCst),
        },
    )
}

async fn handle_verify(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: VerifyParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid verify params: {err}"),
            );
        }
    };

    if parsed.path.trim().is_empty() {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            "verify path must not be empty",
        );
    }

    let engine = Arc::clone(&ctx.engine);
    let target_path = PathBuf::from(parsed.path);
    match tokio::task::spawn_blocking(move || engine.verify_received_file(&target_path)).await {
        Ok(Ok(outcome)) => ok_response(
            id,
            VerifyResult {
                path: sanitize_json_text(&outcome.path.to_string_lossy(), MAX_RPC_PATH_WIDTH),
                ok: outcome.ok,
                expected_hash: outcome.expected_hash,
                actual_hash: outcome.actual_hash,
                bytes: outcome.bytes,
                message: sanitize_json_text(&outcome.message, MAX_RPC_ERROR_WIDTH),
            },
        ),
        Ok(Err(err)) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
        Err(join_err) => err_response(
            Some(id),
            RPC_INTERNAL_ERROR,
            &format!("verify task failed: {join_err}"),
        ),
    }
}

fn handle_history(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: HistoryParams = if params.is_null() {
        HistoryParams { limit: None }
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return err_response(
                    Some(id),
                    RPC_INVALID_PARAMS,
                    &format!("invalid history params: {err}"),
                );
            }
        }
    };

    let limit = parsed.limit.map_or(MAX_HISTORY_ENTRIES, |n| {
        usize::try_from(n).unwrap_or(usize::MAX)
    });

    match ctx.engine.list_history(limit) {
        Ok(records) => {
            let entries = records.into_iter().map(history_record_to_entry).collect();
            ok_response(id, HistoryResult { entries })
        }
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

fn history_record_to_entry(rec: HistoryRecord) -> HistoryEntry {
    let (direction, peer_or_ticket) = if let Some(rest) = rec.peer_id.strip_prefix("send:") {
        ("send".to_owned(), rest.to_owned())
    } else if let Some(rest) = rec.peer_id.strip_prefix("recv:") {
        ("recv".to_owned(), rest.to_owned())
    } else {
        ("get".to_owned(), rec.peer_id)
    };

    let status = match rec.status {
        HistoryStatus::Completed => "completed",
        HistoryStatus::Failed => "failed",
        HistoryStatus::Cancelled => "cancelled",
    }
    .to_owned();

    HistoryEntry {
        transfer_id: rec.transfer_id,
        direction,
        peer_or_ticket: sanitize_json_text(&peer_or_ticket, MAX_RPC_ERROR_WIDTH),
        root_hash: encode_hex(&rec.root_hash),
        files: 1,
        total_bytes: rec.total_bytes,
        dest_path: sanitize_json_text(&rec.dest_path.to_string_lossy(), MAX_RPC_PATH_WIDTH),
        completed_at_unix: rec.completed_at_unix,
        status,
    }
}

fn handle_pause(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: TransferControlParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid pause params: {err}"),
            );
        }
    };
    if parsed.transfer_id.trim().is_empty() {
        return err_response(Some(id), RPC_INVALID_PARAMS, "transferId must not be empty");
    }

    match ctx.engine.pause_transfer(&parsed.transfer_id) {
        Ok(snap) => ok_response(
            id,
            TransferControlResult {
                transfer_id: snap.transfer_id,
                state: snap.state,
            },
        ),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

fn handle_resume(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: TransferControlParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid resume params: {err}"),
            );
        }
    };
    if parsed.transfer_id.trim().is_empty() {
        return err_response(Some(id), RPC_INVALID_PARAMS, "transferId must not be empty");
    }

    match ctx.engine.resume_transfer(&parsed.transfer_id) {
        Ok(snap) => ok_response(
            id,
            TransferControlResult {
                transfer_id: snap.transfer_id,
                state: snap.state,
            },
        ),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

fn validate_mode_flags(
    ctx: &DaemonContext,
    lan_only: Option<bool>,
    force_relay: Option<bool>,
) -> Result<(), &'static str> {
    if lan_only == Some(true) && force_relay == Some(true) {
        return Err("cannot combine --lan-only and --force-relay");
    }
    if force_relay == Some(true) && ctx.mode != NetworkMode::ForceRelay {
        return Err(
            "daemon is not in --force-relay mode; restart `arcd --force-relay` so direct IP transports are disabled",
        );
    }
    if lan_only == Some(true) && ctx.mode == NetworkMode::ForceRelay {
        return Err(
            "daemon is running in --force-relay mode and cannot perform --lan-only transfers",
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

fn err_response(id: Option<JsonRpcId>, code: i32, message: &str) -> serde_json::Value {
    let safe_msg = sanitize_json_text(message, MAX_RPC_ERROR_WIDTH);
    serde_json::to_value(JsonRpcErrorResponse::new(id, code, safe_msg, None))
        .unwrap_or(serde_json::Value::Null)
}

fn queue_offline_contact_offer(
    ctx: &DaemonContext,
    to_identity: [u8; 32],
    endpoints: Vec<arc_core::EndpointId>,
    paths: &[PathBuf],
    note: Option<&str>,
) -> anyhow::Result<SendResult> {
    let mut scanned = Vec::new();
    for p in paths {
        scanned.extend(scan_sender_path(p)?);
    }
    let regular: Vec<_> = scanned.into_iter().filter(|e| !e.is_dir).collect();
    if regular.is_empty() {
        anyhow::bail!("empty selection");
    }
    let total_bytes: u64 = regular.iter().map(|e| e.size).sum();
    let file_count = u64::try_from(regular.len()).unwrap_or(u64::MAX);
    let top_names: Vec<String> = regular
        .iter()
        .take(MAX_TOP_NAMES)
        .map(|e| sanitize_display(&e.rel_path.to_string_lossy(), DISPLAY_WIDTH_CAP))
        .collect();

    let now = SystemClock.now_unix();
    let mut offer_id = [0u8; 16];
    offer_id[..8].copy_from_slice(&now.to_be_bytes());
    offer_id[8..].copy_from_slice(&to_identity[..8]);

    let summary = OfferSummary {
        offer_id,
        root_hash: [0u8; 32],
        file_count,
        total_bytes,
        top_names,
        note: note.map(|n| sanitize_display(n, 256)),
        expires_at_unix: now.saturating_add(arc_core::OUTBOX_DEFAULT_TTL_SECS),
    };
    let transfer_id = encode_hex(&offer_id);
    ctx.identity.enqueue_outbox(
        &ctx.store,
        OutboxItem {
            to_identity,
            target_endpoints: endpoints,
            source_paths: paths.to_vec(),
            summary,
            attempts: 1,
            next_retry_unix: now.saturating_add(1),
            created_at_unix: now,
        },
    )?;

    Ok(SendResult {
        transfer_id,
        ticket: None,
        state: SendState::Queued,
    })
}

fn apply_quarantine_for_latest_history(
    ctx: &DaemonContext,
    transfer_id: &str,
    origin_label: &str,
    fully_trusted: bool,
) {
    if let Ok(entries) = ctx.store.list_history(8)
        && let Some(rec) = entries.into_iter().find(|r| r.transfer_id == transfer_id)
        && rec.dest_path.is_file()
        && let Err(err) = apply_quarantine(&rec.dest_path, origin_label, fully_trusted)
    {
        warn!(error = %err, path = %rec.dest_path.display(), "failed applying quarantine marker");
    }
}

/// Accepts an offer via `ArcEngine`, clears persistent pending entry, applies `C19` quarantine,
/// and broadcasts completion notification (`Phase 4`).
pub async fn accept_offer_and_quarantine(
    ctx: &Arc<DaemonContext>,
    offer_id: OfferId,
    out_dir: PathBuf,
    selection: Option<Vec<usize>>,
    override_fully_trusted: Option<bool>,
) -> anyhow::Result<arc_core::GetOutcome> {
    let peer = ctx.engine.get_offer(&offer_id).map(|r| r.peer);
    let outcome = ctx
        .engine
        .accept_offer(offer_id, selection, &out_dir)
        .await?;
    let _ = ctx.store.remove_pending_offer(&offer_id);
    ctx.record_completed_transfer();

    let (origin_label, default_ft) = match peer {
        Some(ep) => ctx.identity.peer_quarantine_meta(&ep),
        None => ("peer".to_owned(), false),
    };
    let fully_trusted = override_fully_trusted.unwrap_or(default_ft);
    apply_quarantine_for_latest_history(ctx, &outcome.transfer_id, &origin_label, fully_trusted);
    let _ = ctx
        .notifier
        .resolve_offer_action(NotificationAction::Accept { offer_id })
        .await;
    let _ = ctx
        .notifier
        .dispatch(&NotificationPayload::transfer_complete(
            &outcome.transfer_id,
            &origin_label,
            &outcome.out_dir.to_string_lossy(),
        ))
        .await;
    Ok(outcome)
}

fn handle_whoami(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    let addrs = ctx
        .transport
        .local_socket_addrs()
        .into_iter()
        .map(|a| a.to_string())
        .collect();
    ok_response(
        id,
        ctx.identity.whoami(&ctx.transport.endpoint_id_hex(), addrs),
    )
}

fn handle_pair_start(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: PairStartParams = if params.is_null() {
        PairStartParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return err_response(
                    Some(id),
                    RPC_INVALID_PARAMS,
                    &format!("invalid pair.start params: {err}"),
                );
            }
        }
    };

    let addrs = ctx
        .transport
        .local_socket_addrs()
        .into_iter()
        .map(|a| a.to_string())
        .collect();
    let now = SystemClock.now_unix();
    match ctx.identity.start_pairing(
        parsed.display_name.as_deref(),
        &ctx.transport.endpoint_id_hex(),
        addrs,
        now,
    ) {
        Ok(res) => ok_response(id, res),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

async fn handle_pair_join(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: PairJoinParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid pair.join params: {err}"),
            );
        }
    };
    let now = SystemClock.now_unix();
    match ctx
        .identity
        .join_pairing(&ctx.transport, &ctx.store, parsed, now)
        .await
    {
        Ok(res) => ok_response(id, res),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

async fn handle_pair_confirm(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: PairConfirmParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid pair.confirm params: {err}"),
            );
        }
    };
    let now = SystemClock.now_unix();
    match ctx
        .identity
        .confirm_pairing(&ctx.transport, &ctx.store, parsed, now)
        .await
    {
        Ok(res) => ok_response(id, res),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

fn handle_contacts_list(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    ok_response(id, ctx.identity.list_contacts())
}

fn handle_contacts_trust(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ContactTrustParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid contacts.trust params: {err}"),
            );
        }
    };
    let now = SystemClock.now_unix();
    match ctx.identity.update_contact_trust(&ctx.store, &parsed, now) {
        Ok(summary) => ok_response(id, summary),
        Err(err) => err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
    }
}

fn handle_contacts_revoke(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ContactRevokeParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid contacts.revoke params: {err}"),
            );
        }
    };
    let now = SystemClock.now_unix();
    match ctx.identity.revoke_contact(&ctx.store, &parsed, now) {
        Ok((mut res, purged_endpoints)) => {
            let aborted = ctx.engine.revoke_peer_abort_active(&purged_endpoints);
            res.aborted_transfers = u64::try_from(aborted.len()).unwrap_or(u64::MAX);
            ok_response(id, res)
        }
        Err(err) => err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
    }
}

fn handle_offers_list(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    let offers = ctx
        .engine
        .pending_offers()
        .iter()
        .map(|rec| ctx.identity.format_offer_item(rec))
        .collect();
    ok_response(id, OffersListResult { offers })
}

async fn handle_offers_accept(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: OfferRespondParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid offers.accept params: {err}"),
            );
        }
    };
    let offer_id = match parse_hex_16(&parsed.offer_id) {
        Ok(oid) => oid,
        Err(err) => return err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
    };
    let out_dir = parsed.out_dir.map_or_else(
        || resolve_default_downloads_dir(&ctx.data_dir),
        PathBuf::from,
    );
    let _guard = ctx.enter_transfer();
    match accept_offer_and_quarantine(ctx, offer_id, out_dir, parsed.selection, None).await {
        Ok(outcome) => ok_response(
            id,
            GetResult {
                transfer_id: outcome.transfer_id,
                out_dir: outcome.out_dir.to_string_lossy().into_owned(),
                files_received: outcome.files_received,
                bytes_received: outcome.bytes_received,
            },
        ),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

async fn handle_offers_decline(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: OfferRespondParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid offers.decline params: {err}"),
            );
        }
    };
    let offer_id = match parse_hex_16(&parsed.offer_id) {
        Ok(oid) => oid,
        Err(err) => return err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
    };
    let reason = parsed.reason.unwrap_or_else(|| "declined".to_owned());
    match ctx.engine.decline_offer(offer_id, &reason).await {
        Ok(()) => {
            let _ = ctx.store.remove_pending_offer(&offer_id);
            let _ = ctx
                .notifier
                .resolve_offer_action(NotificationAction::Decline { offer_id })
                .await;
            ok_response(id, serde_json::json!({ "declined": true }))
        }
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

fn handle_daemon_install(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: DaemonServiceParams = if params.is_null() {
        DaemonServiceParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return err_response(
                    Some(id),
                    RPC_INVALID_PARAMS,
                    &format!("invalid daemon.install params: {err}"),
                );
            }
        }
    };

    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("arcd"));
    let root = parsed.config_root.as_deref().map(PathBuf::from);
    match install_service(
        &exe,
        &ctx.data_dir,
        root.as_deref(),
        parsed.dry_run.unwrap_or(false),
    ) {
        Ok(out) => ok_response(
            id,
            DaemonServiceResult {
                action: out.action,
                service_path: out.service_path.to_string_lossy().into_owned(),
                installed: out.installed,
                detail: out.detail,
            },
        ),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

fn handle_daemon_uninstall(id: JsonRpcId, params: serde_json::Value) -> serde_json::Value {
    let parsed: DaemonServiceParams = if params.is_null() {
        DaemonServiceParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return err_response(
                    Some(id),
                    RPC_INVALID_PARAMS,
                    &format!("invalid daemon.uninstall params: {err}"),
                );
            }
        }
    };
    let root = parsed.config_root.as_deref().map(PathBuf::from);
    match uninstall_service(root.as_deref(), parsed.dry_run.unwrap_or(false)) {
        Ok(out) => ok_response(
            id,
            DaemonServiceResult {
                action: out.action,
                service_path: out.service_path.to_string_lossy().into_owned(),
                installed: out.installed,
                detail: out.detail,
            },
        ),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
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
