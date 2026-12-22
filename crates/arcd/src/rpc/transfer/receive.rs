//! `get`, `recv`, startup/post-restart download resumption, and quarantine helpers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use arc_core::{
    Clock, CoreError, CoreEvent, DISPLAY_WIDTH_CAP, EventSink, HistoryFile, HistoryRecord,
    HistoryStatus, SystemClock, encode_hex,
};
use arc_ipc::{GetParams, GetResult, JsonRpcId, RPC_INVALID_PARAMS, RecvParams, RecvResult};
use arc_notify::NotificationPayload;
use arc_proto::Ticket;
use arc_safety::{apply_quarantine, sanitize_display};
use arc_storage::MAX_HISTORY_ENTRIES;
use tracing::warn;

use super::offer_accept::accept_offer_and_quarantine;
use crate::env::resolve_default_downloads_dir;
use crate::rpc::{
    DaemonContext, core_error_response, err_response, ok_response, parse_params, parse_params_or,
    validate_mode_flags,
};

const STARTUP_RESUME_INITIAL_DELAY: Duration = Duration::from_millis(500);
const RESUME_RETRY_BACKOFFS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(5)];

pub(in crate::rpc) async fn handle_get(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: GetParams = match parse_params(&id, "get", params) {
        Ok(p) => p,
        Err(resp) => return resp,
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

    let decoded = Ticket::decode(&parsed.ticket, now).ok();
    let tracked_id = decoded.as_ref().map(|t| encode_hex(&t.root_hash[..16]));
    let _dl_guard = tracked_id
        .as_ref()
        .map(|tid| ctx.enter_download(tid.clone()));

    if let Some(ticket) = decoded {
        let transfer_id = encode_hex(&ticket.root_hash[..16]);
        ctx.engine.events().register_transfer_meta(
            &transfer_id,
            Some(ticket.endpoint_id),
            None,
            None,
            1,
        );
        if let Some(resp) = try_local_dedup(ctx, &id, &transfer_id, &ticket, &out_dir, now).await {
            return resp;
        }
    }

    let prev_download_limit = parsed.limit_rate_bps.map(|limit| {
        let prev = ctx.transport.download_limit_bps();
        ctx.transport.set_download_limit_bps(limit);
        prev
    });

    let get_result = ctx.engine.get_by_ticket(&parsed.ticket, &out_dir).await;
    if let Some(prev) = prev_download_limit {
        ctx.transport.set_download_limit_bps(prev);
    }

    match get_result {
        Ok(outcome) => {
            ctx.record_completed_transfer();
            apply_quarantine_to_transfer(ctx, &outcome.transfer_id, "ticket", false).await;
            notify_get_done(ctx, &outcome).await;
            ok_response(
                id,
                GetResult {
                    transfer_id: outcome.transfer_id,
                    out_dir: outcome.out_dir.to_string_lossy().into_owned(),
                    files_received: outcome.files_received,
                    bytes_received: outcome.bytes_received,
                    dedup_bytes: None,
                },
            )
        }
        Err(err) => {
            if let Some(tid) = &tracked_id {
                ctx.engine.events().clear_transfer(tid);
            }
            notify_get_failed(ctx, &parsed.ticket, now, &err).await;
            core_error_response(id, &err)
        }
    }
}

/// Attempts `D18` local content-addressed dedup off the async runtime without leaving mismatched copies.
async fn try_local_dedup(
    ctx: &DaemonContext,
    id: &JsonRpcId,
    transfer_id: &str,
    ticket: &Ticket,
    out_dir: &std::path::Path,
    now: u64,
) -> Option<serde_json::Value> {
    let engine = Arc::clone(&ctx.engine);
    let dedup_dir = out_dir.to_path_buf();
    let root_hash = ticket.root_hash;
    let expected_bytes = ticket.total_bytes;

    let dedup_dest = tokio::task::spawn_blocking(move || {
        let Ok(Some(dest)) = engine.check_local_dedup(root_hash, &dedup_dir) else {
            return None;
        };
        if std::fs::metadata(&dest).map_or(0, |m| m.len()) == expected_bytes {
            Some(dest)
        } else {
            // Remove stray copy if its size does not match the ticket.
            let _ = std::fs::remove_file(&dest);
            None
        }
    })
    .await
    .ok()
    .flatten()?;

    let record = HistoryRecord {
        transfer_id: transfer_id.to_owned(),
        peer_id: encode_hex(&ticket.endpoint_id),
        file_name: sanitize_display(&ticket.file_name, DISPLAY_WIDTH_CAP),
        dest_path: dedup_dest.clone(),
        files: vec![HistoryFile {
            path: dedup_dest,
            size: ticket.total_bytes,
            blake3: ticket.root_hash,
        }],
        total_bytes: ticket.total_bytes,
        root_hash: ticket.root_hash,
        status: HistoryStatus::Completed,
        completed_at_unix: now,
        error_reason: None,
    };
    let store = Arc::clone(&ctx.store);
    let tid_log = transfer_id.to_owned();
    if let Ok(Err(err)) =
        tokio::task::spawn_blocking(move || store.append_history(&record, now)).await
    {
        warn!(error = %err, transfer_id = %tid_log, "failed to append dedup get history");
    }

    apply_quarantine_to_transfer(ctx, transfer_id, "ticket", false).await;
    ctx.engine.events().emit_progress_update(
        transfer_id,
        "complete",
        ticket.total_bytes,
        ticket.total_bytes,
        1,
        1,
        Some("local · dedup".to_owned()),
        Some(0),
    );
    ctx.engine.events().emit(CoreEvent::TransferComplete {
        transfer_id: transfer_id.to_owned(),
        files_received: 1,
        bytes_received: ticket.total_bytes,
    });
    let outcome = arc_core::GetOutcome {
        transfer_id: transfer_id.to_owned(),
        out_dir: out_dir.to_path_buf(),
        files_received: 1,
        bytes_received: ticket.total_bytes,
    };
    notify_get_done(ctx, &outcome).await;
    ctx.record_completed_transfer();
    Some(ok_response(
        id.clone(),
        GetResult {
            transfer_id: outcome.transfer_id,
            out_dir: outcome.out_dir.to_string_lossy().into_owned(),
            files_received: 1,
            bytes_received: ticket.total_bytes,
            dedup_bytes: Some(ticket.total_bytes),
        },
    ))
}

pub(in crate::rpc) async fn handle_recv(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: RecvParams = match parse_params_or(&id, "recv", params, || RecvParams {
        out_dir: None,
        auto: None,
    }) {
        Ok(p) => p,
        Err(resp) => return resp,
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
            transfers_completed: ctx.transfers_completed_count(),
        },
    )
}

/// Marks every file published by the newest history record of `transfer_id` (`C19`).
pub(super) async fn apply_quarantine_to_transfer(
    ctx: &DaemonContext,
    transfer_id: &str,
    origin_label: &str,
    fully_trusted: bool,
) {
    let store = Arc::clone(&ctx.store);
    let tid = transfer_id.to_owned();
    let label = origin_label.to_owned();
    let _ = tokio::task::spawn_blocking(move || {
        let Ok(entries) = store.list_history(MAX_HISTORY_ENTRIES) else {
            return;
        };
        let Some(rec) = entries.into_iter().find(|r| r.transfer_id == tid) else {
            return;
        };
        for file in rec.file_entries() {
            if file.path.is_file()
                && let Err(err) = apply_quarantine(&file.path, &label, fully_trusted)
            {
                warn!(error = %err, path = %file.path.display(), "failed applying quarantine marker");
            }
        }
    })
    .await;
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

async fn notify_get_failed(ctx: &DaemonContext, ticket: &str, now: u64, err: &CoreError) {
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

const fn is_transient_resume_error(err: &CoreError) -> bool {
    matches!(
        err,
        CoreError::Transport(_) | CoreError::DataPlane(_) | CoreError::Undelivered { .. }
    )
}

/// Spawns a tracked background download for a persisted resume record.
pub(super) fn spawn_resumed_download(
    ctx: &Arc<DaemonContext>,
    transfer_id: String,
    ticket: String,
    out_dir: PathBuf,
    wait_for_startup: bool,
) {
    let task_ctx = Arc::clone(ctx);
    ctx.spawn_background_task(async move {
        let _guard = task_ctx.enter_transfer();
        let _dl_guard = task_ctx.enter_download(transfer_id.clone());

        let now = SystemClock.now_unix();
        if let Ok(decoded) = Ticket::decode(&ticket, now) {
            task_ctx.engine.events().register_transfer_meta(
                &transfer_id,
                Some(decoded.endpoint_id),
                None,
                None,
                1,
            );
        }
        task_ctx.engine.events().mark_transfer_resumed(&transfer_id);

        if wait_for_startup && sleep_or_shutdown(&task_ctx, STARTUP_RESUME_INITIAL_DELAY).await {
            task_ctx.engine.events().clear_transfer(&transfer_id);
            return;
        }

        let mut attempt = 0usize;
        loop {
            if task_ctx.is_shutting_down() {
                task_ctx.engine.events().clear_transfer(&transfer_id);
                return;
            }
            match task_ctx.engine.get_by_ticket(&ticket, &out_dir).await {
                Ok(outcome) => {
                    task_ctx.record_completed_transfer();
                    apply_quarantine_to_transfer(&task_ctx, &outcome.transfer_id, "ticket", false)
                        .await;
                    notify_get_done(&task_ctx, &outcome).await;
                    return;
                }
                Err(err) if is_transient_resume_error(&err) => {
                    if let Some(&backoff) = RESUME_RETRY_BACKOFFS.get(attempt) {
                        attempt = attempt.saturating_add(1);
                        warn!(
                            error = %err,
                            %transfer_id,
                            retry_in_secs = backoff.as_secs(),
                            "transient error resuming download; retrying"
                        );
                        if sleep_or_shutdown(&task_ctx, backoff).await {
                            task_ctx.engine.events().clear_transfer(&transfer_id);
                            return;
                        }
                        continue;
                    }
                    // Preserve resume record on transient network errors so a later resume or restart can retry.
                    task_ctx.engine.events().clear_transfer(&transfer_id);
                    warn!(error = %err, %transfer_id, "resumed download deferred after transient network error");
                    return;
                }
                Err(err) => {
                    // Permanent error (e.g. expired/invalid ticket, cancelled, integrity failure):
                    // drop the resume row so it is not retried endlessly.
                    let _ = task_ctx.store.remove_resume(&transfer_id);
                    task_ctx.engine.events().clear_transfer(&transfer_id);
                    warn!(error = %err, %transfer_id, "could not restart an interrupted download");
                    return;
                }
            }
        }
    });
}

async fn sleep_or_shutdown(ctx: &DaemonContext, delay: Duration) -> bool {
    tokio::select! {
        () = tokio::time::sleep(delay) => ctx.is_shutting_down(),
        () = ctx.shutdown_requested() => true,
    }
}

/// Starts the downloads that were running when the daemon last stopped.
///
/// Each one runs in its own tracked background task so a slow or unreachable sender never
/// holds up startup and shutdown drains or cancels it cleanly.
pub(crate) fn resume_interrupted_downloads(ctx: &Arc<DaemonContext>) {
    for download in ctx.engine.interrupted_downloads() {
        spawn_resumed_download(
            ctx,
            download.transfer_id,
            download.ticket,
            download.out_dir,
            true,
        );
    }
}
