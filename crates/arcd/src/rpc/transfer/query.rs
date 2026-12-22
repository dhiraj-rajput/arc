//! Transfer inspection and verification RPC handlers (`verify`, `history`, `transfers.list`).

use std::path::PathBuf;
use std::sync::Arc;

use arc_core::{HistoryRecord, HistoryStatus, encode_hex};
use arc_ipc::{
    HistoryEntry, HistoryParams, HistoryResult, JsonRpcId, RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS,
    TransferListItem, TransfersListResult, VerifyParams, VerifyResult,
};
use arc_safety::sanitize_json_text;
use arc_storage::MAX_HISTORY_ENTRIES;

use crate::rpc::{
    DaemonContext, MAX_RPC_ERROR_WIDTH, MAX_RPC_PATH_WIDTH, core_error_response, err_response,
    ok_response, parse_params, parse_params_or,
};

pub(in crate::rpc) async fn handle_verify(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: VerifyParams = match parse_params(&id, "verify", params) {
        Ok(p) => p,
        Err(resp) => return resp,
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

pub(in crate::rpc) async fn handle_history(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: HistoryParams =
        match parse_params_or(&id, "history", params, || HistoryParams { limit: None }) {
            Ok(p) => p,
            Err(resp) => return resp,
        };

    let limit = parsed.limit.map_or(MAX_HISTORY_ENTRIES, |n| {
        usize::try_from(n).unwrap_or(usize::MAX)
    });

    let engine = Arc::clone(&ctx.engine);
    match tokio::task::spawn_blocking(move || engine.list_history(limit)).await {
        Ok(Ok(records)) => {
            let entries = records.into_iter().map(history_record_to_entry).collect();
            ok_response(id, HistoryResult { entries })
        }
        Ok(Err(err)) => core_error_response(id, &err),
        Err(join_err) => err_response(
            Some(id),
            RPC_INTERNAL_ERROR,
            &format!("history task failed: {join_err}"),
        ),
    }
}

pub(in crate::rpc) fn handle_transfers_list(
    ctx: &DaemonContext,
    id: JsonRpcId,
) -> serde_json::Value {
    let events = ctx.engine.events();
    let mut transfers: Vec<TransferListItem> = ctx
        .engine
        .transfer_snapshots()
        .into_iter()
        .map(|(snap, outbound)| TransferListItem {
            peer: events
                .transfer_peer(&snap.transfer_id)
                .map(|p| encode_hex(&p)),
            transfer_id: snap.transfer_id,
            state: snap.state,
            direction: if outbound { "out" } else { "in" }.to_owned(),
            route: snap.route,
            bytes_transferred: snap.bytes_transferred,
            total_bytes: snap.total_bytes,
            throughput_bps: snap.throughput_bps,
            eta_secs: snap.eta_secs,
            stalled: snap.stalled,
        })
        .collect();
    let running = |state: &str| matches!(state, "transferring" | "verifying" | "paused" | "queued");
    transfers.sort_by(|a, b| {
        running(&b.state)
            .cmp(&running(&a.state))
            .then_with(|| a.transfer_id.cmp(&b.transfer_id))
    });
    ok_response(id, TransfersListResult { transfers })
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
