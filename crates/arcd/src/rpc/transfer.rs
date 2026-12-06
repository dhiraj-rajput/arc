//! Transfer RPC handlers: doctor, send, get, recv, verify, history, pause and resume.

use super::core_error_response;
use super::{
    Arc, Clock, DISPLAY_WIDTH_CAP, DaemonContext, DoctorCheck, DoctorCheckStatus, DoctorParams,
    DoctorResult, EventSink, GetParams, GetResult, HistoryEntry, HistoryParams, HistoryRecord,
    HistoryResult, HistoryStatus, JsonRpcId, MAX_HISTORY_ENTRIES, MAX_RPC_ERROR_WIDTH,
    MAX_RPC_PATH_WIDTH, MAX_TOP_NAMES, NetworkMode, NotificationAction, NotificationPayload,
    OfferId, OfferSummary, Ordering, OutboxItem, PathBuf, ProbeStatus, RPC_INTERNAL_ERROR,
    RPC_INVALID_PARAMS, RecvParams, RecvResult, SendOutcomeState, SendParams, SendResult,
    SendState, SystemClock, Ticket, TransferControlParams, TransferControlResult, VerifyParams,
    VerifyResult, apply_quarantine, encode_hex, err_response, ok_response, parse_endpoint_id,
    resolve_default_downloads_dir, sanitize_display, sanitize_json_text, scan_sender_path,
    validate_mode_flags, warn,
};

pub(super) async fn handle_doctor(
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

pub(super) async fn handle_send(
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

            record_send_history(ctx, &outcome, &paths, now);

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
            core_error_response(id, &err)
        }
    }
}

/// Records ticket shares. Offers to a peer are recorded by the engine once the peer answers.
pub(super) fn record_send_history(
    ctx: &DaemonContext,
    outcome: &arc_core::SendOutcome,
    paths: &[PathBuf],
    now_unix: u64,
) {
    let Some(ticket_str) = &outcome.ticket else {
        return;
    };
    let Ok(ticket) = Ticket::decode(ticket_str, now_unix) else {
        return;
    };
    let status = match outcome.state {
        SendOutcomeState::Declined => HistoryStatus::Failed,
        SendOutcomeState::Completed | SendOutcomeState::Queued => HistoryStatus::Completed,
    };

    let record = HistoryRecord {
        transfer_id: outcome.transfer_id.clone(),
        peer_id: format!("send:{ticket_str}"),
        file_name: sanitize_display(&ticket.file_name, DISPLAY_WIDTH_CAP),
        dest_path: paths.first().cloned().unwrap_or_default(),
        total_bytes: ticket.total_bytes,
        root_hash: ticket.root_hash,
        status,
        completed_at_unix: now_unix,
        error_reason: None,
        files: Vec::new(),
    };
    if let Err(err) = ctx.store.append_history(&record, now_unix) {
        warn!(error = %err, transfer_id = %outcome.transfer_id, "failed to append send history");
    }
}

pub(super) async fn handle_get(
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
                files: Vec::new(),
                total_bytes: ticket.total_bytes,
                root_hash: ticket.root_hash,
                status: HistoryStatus::Completed,
                completed_at_unix: now,
                error_reason: None,
            };
            if let Err(err) = ctx.store.append_history(&record, now) {
                warn!(error = %err, %transfer_id, "failed to append dedup get history");
            }
            apply_quarantine_to_transfer(ctx, &transfer_id, "ticket", false);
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
            apply_quarantine_to_transfer(ctx, &outcome.transfer_id, "ticket", false);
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
        Err(err) => core_error_response(id, &err),
    }
}

pub(super) async fn handle_recv(
    ctx: &Arc<DaemonContext>,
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
        // Unknown senders stay pending until the user accepts them by hand.
        let pending = ctx
            .engine
            .pending_offers()
            .into_iter()
            .filter(|offer| ctx.identity.is_trusted_contact(&offer.peer));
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
            if let Err(err) = accept_offer_and_quarantine(
                ctx,
                offer.summary.offer_id,
                out_dir.clone(),
                None,
                None,
            )
            .await
            {
                warn!(error = %err, %transfer_id, "recv --auto failed to accept offer");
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

pub(super) async fn handle_verify(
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
        Ok(Err(err)) => core_error_response(id, &err),
        Err(join_err) => err_response(
            Some(id),
            RPC_INTERNAL_ERROR,
            &format!("verify task failed: {join_err}"),
        ),
    }
}

pub(super) fn handle_history(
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

pub(super) fn history_record_to_entry(rec: HistoryRecord) -> HistoryEntry {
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

    let files = u64::try_from(rec.files.len().max(1)).unwrap_or(u64::MAX);

    HistoryEntry {
        transfer_id: rec.transfer_id,
        direction,
        peer_or_ticket: sanitize_json_text(&peer_or_ticket, MAX_RPC_ERROR_WIDTH),
        root_hash: encode_hex(&rec.root_hash),
        files,
        total_bytes: rec.total_bytes,
        dest_path: sanitize_json_text(&rec.dest_path.to_string_lossy(), MAX_RPC_PATH_WIDTH),
        completed_at_unix: rec.completed_at_unix,
        status,
    }
}

pub(super) async fn handle_cancel(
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
                &format!("invalid cancel params: {err}"),
            );
        }
    };
    if parsed.transfer_id.trim().is_empty() {
        return err_response(Some(id), RPC_INVALID_PARAMS, "transferId must not be empty");
    }

    match ctx.engine.cancel(parsed.transfer_id.trim()).await {
        Ok(snap) => ok_response(
            id,
            TransferControlResult {
                transfer_id: snap.transfer_id,
                state: snap.state,
            },
        ),
        Err(err) => core_error_response(id, &err),
    }
}

pub(super) fn handle_pause(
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
        Err(err) => core_error_response(id, &err),
    }
}

pub(super) fn handle_resume(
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
        Err(err) => core_error_response(id, &err),
    }
}

pub(super) fn queue_offline_contact_offer(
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

/// Marks every file published by the newest history record of `transfer_id` (`C19`).
pub(super) fn apply_quarantine_to_transfer(
    ctx: &DaemonContext,
    transfer_id: &str,
    origin_label: &str,
    fully_trusted: bool,
) {
    let Ok(entries) = ctx.store.list_history(MAX_HISTORY_ENTRIES) else {
        return;
    };
    let Some(rec) = entries.into_iter().find(|r| r.transfer_id == transfer_id) else {
        return;
    };
    for file in rec.file_entries() {
        if file.path.is_file()
            && let Err(err) = apply_quarantine(&file.path, origin_label, fully_trusted)
        {
            warn!(error = %err, path = %file.path.display(), "failed applying quarantine marker");
        }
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
    ctx.record_completed_transfer();

    let (origin_label, default_ft) = match peer {
        Some(ep) => ctx.identity.peer_quarantine_meta(&ep),
        None => ("peer".to_owned(), false),
    };
    let fully_trusted = override_fully_trusted.unwrap_or(default_ft);
    apply_quarantine_to_transfer(ctx, &outcome.transfer_id, &origin_label, fully_trusted);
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
