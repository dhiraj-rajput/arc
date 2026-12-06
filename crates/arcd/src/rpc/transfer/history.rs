//! `verify` and `history`.

use crate::rpc::core_error_response;
use crate::rpc::{
    Arc, DaemonContext, HistoryEntry, HistoryParams, HistoryRecord, HistoryResult, HistoryStatus,
    JsonRpcId, MAX_HISTORY_ENTRIES, MAX_RPC_ERROR_WIDTH, MAX_RPC_PATH_WIDTH, PathBuf,
    RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS, VerifyParams, VerifyResult, encode_hex, err_response,
    ok_response, sanitize_json_text,
};

pub(in crate::rpc) async fn handle_verify(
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

pub(in crate::rpc) fn handle_history(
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

pub(in crate::rpc) fn history_record_to_entry(rec: HistoryRecord) -> HistoryEntry {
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
