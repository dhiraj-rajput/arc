//! `cancel`, `pause` and `resume`.

use crate::identity::parse_hex_16;
use crate::rpc::core_error_response;
use crate::rpc::{
    DaemonContext, JsonRpcId, RPC_INVALID_PARAMS, TransferControlParams, TransferControlResult,
    err_response, ok_response,
};

pub(in crate::rpc) async fn handle_cancel(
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

    let transfer_id = parsed.transfer_id.trim();
    let unsent = parse_hex_16(transfer_id)
        .is_ok_and(|offer_id| ctx.identity.cancel_outbox(&ctx.store, &offer_id));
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

pub(in crate::rpc) fn handle_pause(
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

pub(in crate::rpc) fn handle_resume(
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
