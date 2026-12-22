//! System RPC handlers: `handshake`, `status`, and `events.replay`.

use arc_ipc::{
    EventsReplayParams, EventsReplayResult, HandshakeParams, IPC_PROTOCOL_VERSION, IpcError,
    JsonRpcId, RPC_INTERNAL_ERROR, RPC_VERSION_MISMATCH, StatusResult, check_handshake,
};

use super::{DaemonContext, err_response, ok_response, parse_optional_params, parse_params};

pub(super) fn handle_handshake(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: HandshakeParams = match parse_params(&id, "handshake", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };

    let caps = vec![
        "send".to_owned(),
        "get".to_owned(),
        "recv".to_owned(),
        "verify".to_owned(),
        "history".to_owned(),
        "transfers.list".to_owned(),
        "pause".to_owned(),
        "resume".to_owned(),
        "cancel".to_owned(),
        "doctor".to_owned(),
        "benchmark.run".to_owned(),
        "status".to_owned(),
        "shutdown".to_owned(),
        "route-events".to_owned(),
        "whoami".to_owned(),
        "pair".to_owned(),
        "contacts".to_owned(),
        "contacts.presence".to_owned(),
        "offers".to_owned(),
        "offers.manifest".to_owned(),
        "approvals".to_owned(),
        "bandwidth-throttle".to_owned(),
        "config".to_owned(),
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
                IPC_PROTOCOL_VERSION
            ),
        ),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

pub(super) fn handle_status(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    ok_response(
        id,
        StatusResult {
            running: !ctx.is_shutting_down(),
            pid: Some(std::process::id()),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            uptime_secs: ctx.started_at.elapsed().as_secs(),
            active_transfers: ctx.active_transfers_count(),
            network_mode: Some(ctx.network_mode_label().to_owned()),
        },
    )
}

pub(super) fn handle_events_replay(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: EventsReplayParams = match parse_optional_params(&id, "events.replay", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let (latest_seq, events) = ctx
        .engine
        .events()
        .replay_since(parsed.since_seq.unwrap_or(0));
    ok_response(id, EventsReplayResult { latest_seq, events })
}
