//! `get`, `recv` and quarantine of what arrived.

use crate::rpc::core_error_response;
use crate::rpc::{
    Arc, Clock, DISPLAY_WIDTH_CAP, DaemonContext, EventSink, GetParams, GetResult, HistoryRecord,
    HistoryStatus, JsonRpcId, MAX_HISTORY_ENTRIES, NotificationAction, NotificationPayload,
    OfferId, Ordering, PathBuf, RPC_INVALID_PARAMS, RecvParams, RecvResult, SystemClock, Ticket,
    apply_quarantine, encode_hex, err_response, ok_response, resolve_default_downloads_dir,
    sanitize_display, validate_mode_flags, warn,
};

#[allow(clippy::too_many_lines)]
pub(in crate::rpc) async fn handle_get(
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

    if let Err(msg) = validate_mode_flags(
        ctx,
        parsed.lan_only,
        parsed.force_relay,
        parsed.relay_url.as_deref(),
    ) {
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
            notify_get_done(ctx, &outcome).await;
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
        Err(err) => {
            notify_get_failed(ctx, &parsed.ticket, now, &err).await;
            core_error_response(id, &err)
        }
    }
}

pub(in crate::rpc) async fn handle_recv(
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

/// Marks every file published by the newest history record of `transfer_id` (`C19`).
pub(in crate::rpc) fn apply_quarantine_to_transfer(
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

async fn notify_get_done(ctx: &DaemonContext, outcome: &arc_core::GetOutcome) {
    let _ = ctx
        .notifier
        .dispatch(&NotificationPayload::transfer_complete(
            &outcome.transfer_id,
            "ticket",
            &outcome.out_dir.to_string_lossy(),
        ))
        .await;
}

async fn notify_get_failed(ctx: &DaemonContext, ticket: &str, now: u64, err: &arc_core::CoreError) {
    let transfer_id = Ticket::decode(ticket, now)
        .map_or_else(|_| "ticket".to_owned(), |t| encode_hex(&t.root_hash[..16]));
    let _ = ctx
        .notifier
        .dispatch(&NotificationPayload::transfer_failed(
            &transfer_id,
            &err.to_string(),
        ))
        .await;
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
    let record = ctx.engine.get_offer(&offer_id);
    let peer = record.as_ref().map(|r| r.peer);
    if let Some(rec) = &record {
        ctx.engine.events().register_transfer_meta(
            &encode_hex(&offer_id),
            Some(rec.peer),
            None,
            None,
            rec.summary.file_count,
        );
    }
    let outcome = match ctx.engine.accept_offer(offer_id, selection, &out_dir).await {
        Ok(outcome) => outcome,
        Err(err) => {
            let _ = ctx
                .notifier
                .dispatch(&NotificationPayload::transfer_failed(
                    &encode_hex(&offer_id),
                    &err.to_string(),
                ))
                .await;
            return Err(err.into());
        }
    };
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

/// Starts the downloads that were running when the daemon last stopped.
///
/// Each one runs in its own task, so a slow or unreachable sender never holds up startup.
/// Blocks already stored are reused, so only the missing data is fetched again.
pub(crate) fn resume_interrupted_downloads(ctx: &Arc<DaemonContext>) {
    for download in ctx.engine.interrupted_downloads() {
        let ctx = Arc::clone(ctx);
        tokio::spawn(async move {
            let _guard = ctx.enter_transfer();
            match ctx
                .engine
                .get_by_ticket(&download.ticket, &download.out_dir)
                .await
            {
                Ok(outcome) => {
                    ctx.record_completed_transfer();
                    apply_quarantine_to_transfer(&ctx, &outcome.transfer_id, "ticket", false);
                    notify_get_done(&ctx, &outcome).await;
                }
                Err(err) => {
                    // An expired or unusable ticket would otherwise be retried at every start.
                    let _ = ctx.store.remove_resume(&download.transfer_id);
                    warn!(error = %err, "could not restart an interrupted download");
                }
            }
        });
    }
}
