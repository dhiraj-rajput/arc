//! `cancel`, `pause` and `resume` transfer control handlers.

use std::sync::Arc;

use arc_ipc::{
    JsonRpcId, RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS, TransferControlParams, TransferControlResult,
};

use super::receive::spawn_resumed_download;
use crate::identity::parse_hex_16;
use crate::rpc::{DaemonContext, core_error_response, err_response, ok_response, parse_params};

pub(in crate::rpc) async fn handle_cancel(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: TransferControlParams = match parse_params(&id, "cancel", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let transfer_id = parsed.transfer_id.trim();
    if transfer_id.is_empty() {
        return err_response(Some(id), RPC_INVALID_PARAMS, "transferId must not be empty");
    }

    let unsent = if let Ok(offer_id) = parse_hex_16(transfer_id) {
        let identity = ctx.identity.clone();
        let store = Arc::clone(&ctx.store);
        tokio::task::spawn_blocking(move || identity.cancel_outbox(&store, &offer_id))
            .await
            .unwrap_or(false)
    } else {
        false
    };
    match ctx.engine.cancel(transfer_id).await {
        Ok(snap) => ok_response(
            id,
            TransferControlResult {
                transfer_id: snap.transfer_id,
                state: snap.state,
            },
        ),
        // Saved before the last restart and never delivered: removing it was the cancellation.
        Err(arc_core::CoreError::TransferNotFound { .. }) if unsent => ok_response(
            id,
            TransferControlResult {
                transfer_id: transfer_id.to_owned(),
                state: "cancelled".to_owned(),
            },
        ),
        Err(err) => core_error_response(id, &err),
    }
}

pub(in crate::rpc) async fn handle_pause(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: TransferControlParams = match parse_params(&id, "pause", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let transfer_id = parsed.transfer_id.trim().to_owned();
    if transfer_id.is_empty() {
        return err_response(Some(id), RPC_INVALID_PARAMS, "transferId must not be empty");
    }

    let engine = Arc::clone(&ctx.engine);
    match tokio::task::spawn_blocking(move || engine.pause_transfer(&transfer_id)).await {
        Ok(Ok(snap)) => ok_response(
            id,
            TransferControlResult {
                transfer_id: snap.transfer_id,
                state: snap.state,
            },
        ),
        Ok(Err(err)) => core_error_response(id, &err),
        Err(join_err) => err_response(
            Some(id),
            RPC_INTERNAL_ERROR,
            &format!("pause task failed: {join_err}"),
        ),
    }
}

pub(in crate::rpc) async fn handle_resume(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: TransferControlParams = match parse_params(&id, "resume", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let transfer_id = parsed.transfer_id.trim().to_owned();
    if transfer_id.is_empty() {
        return err_response(Some(id), RPC_INVALID_PARAMS, "transferId must not be empty");
    }

    let has_active = ctx.has_active_download(&transfer_id);
    let engine = Arc::clone(&ctx.engine);
    let tid_lookup = transfer_id.clone();
    let resumed = tokio::task::spawn_blocking(move || {
        let snap = engine.resume_transfer(&tid_lookup)?;
        let persisted = if has_active {
            None
        } else {
            engine.persisted_resume_record(&tid_lookup).ok().flatten()
        };
        Ok::<_, arc_core::CoreError>((snap, persisted))
    })
    .await;

    match resumed {
        Ok(Ok((snap, persisted))) => {
            if let Some(rec) = persisted
                && let (Some(ticket), Some(out_dir)) = (rec.ticket, rec.out_dir)
            {
                spawn_resumed_download(ctx, transfer_id, ticket, out_dir, false);
            }
            ok_response(
                id,
                TransferControlResult {
                    transfer_id: snap.transfer_id,
                    state: snap.state,
                },
            )
        }
        Ok(Err(err)) => core_error_response(id, &err),
        Err(join_err) => err_response(
            Some(id),
            RPC_INTERNAL_ERROR,
            &format!("resume task failed: {join_err}"),
        ),
    }
}
