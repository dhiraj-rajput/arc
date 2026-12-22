//! Sender-approval RPC handlers (`approvals.list`, `approvals.respond`).

use arc_core::encode_hex;
use arc_ipc::{
    ApprovalItem, ApprovalRespondParams, ApprovalRespondResult, ApprovalsListResult, JsonRpcId,
    RPC_INVALID_PARAMS,
};

use super::{DaemonContext, err_response, ok_response, parse_params};

pub(super) fn handle_approvals_list(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    let approvals = ctx
        .transport
        .pending_approvals()
        .into_iter()
        .map(|item| ApprovalItem {
            transfer_id: item.transfer_id,
            root_hash: encode_hex(&item.root_hash),
            waiting_peers: item.waiting_peers.iter().map(|p| encode_hex(p)).collect(),
        })
        .collect();
    ok_response(id, ApprovalsListResult { approvals })
}

pub(super) fn handle_approvals_respond(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ApprovalRespondParams = match parse_params(&id, "approvals.respond", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let Some(root_hash) = ctx
        .transport
        .respond_approval(&parsed.transfer_id, parsed.allow)
    else {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            "unknown pending approval transferId",
        );
    };
    ok_response(
        id,
        ApprovalRespondResult {
            transfer_id: encode_hex(&root_hash[..16]),
            allowed: parsed.allow,
        },
    )
}
