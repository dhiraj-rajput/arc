//! Identity and over-QUIC `CPace` pairing RPC handlers (`identity.whoami`, `pair.*`).

use std::net::SocketAddr;
use std::sync::Arc;

use arc_core::{Clock, SystemClock, parse_endpoint_id};
use arc_ipc::{
    JsonRpcId, PairChangedEvent, PairConfirmParams, PairJoinParams, PairStartParams,
    RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS,
};
use arc_notify::NotificationPayload;

use super::{DaemonContext, err_response, ok_response, parse_optional_params, parse_params};
use crate::identity::parse_hex_16;

pub(super) fn handle_whoami(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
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

pub(super) fn handle_pair_status(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    let now = SystemClock.now_unix();
    ok_response(id, ctx.identity.pairing_status(now))
}

pub(super) fn handle_pair_start(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: PairStartParams = match parse_optional_params(&id, "pair.start", params) {
        Ok(p) => p,
        Err(resp) => return resp,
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
        parsed.auto_confirm_sas == Some(true),
        &ctx.transport.endpoint_id_hex(),
        addrs,
        now,
    ) {
        Ok(res) => {
            if ctx.note_pair_stage("waiting:") {
                ctx.engine.events().emit_pair_changed(PairChangedEvent {
                    role: "host".to_owned(),
                    status: "waiting".to_owned(),
                    session_id: None,
                    peer_handle: None,
                    peer_fingerprint: None,
                    sas_words: Vec::new(),
                });
            }
            ok_response(id, res)
        }
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

pub(super) async fn handle_pair_join(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: PairJoinParams = match parse_params(&id, "pair.join", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = parse_endpoint_id(&parsed.peer_endpoint_id) {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            &format!("invalid peerEndpointId: {err}"),
        );
    }
    if let Some(addr_str) = parsed.peer_addr.as_deref().filter(|s| !s.trim().is_empty())
        && let Err(err) = addr_str.parse::<SocketAddr>()
    {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            &format!("invalid peerAddr `{addr_str}`: {err}"),
        );
    }

    let now = SystemClock.now_unix();
    match ctx
        .identity
        .join_pairing(&ctx.transport, &ctx.store, parsed, now)
        .await
    {
        Ok(outcome) => {
            let res = outcome.result;
            ctx.engine.events().emit_pair_changed(PairChangedEvent {
                role: "joiner".to_owned(),
                status: res.status.clone(),
                session_id: Some(res.session_id.clone()),
                peer_handle: Some(res.peer_handle.clone()),
                peer_fingerprint: Some(res.peer_fingerprint.clone()),
                sas_words: res.sas_words.clone(),
            });
            if let Some(alert) = outcome.security_alert {
                let _ = ctx
                    .notifier
                    .dispatch(&NotificationPayload::security_alert(&alert))
                    .await;
            }
            ok_response(id, res)
        }
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

pub(super) async fn handle_pair_confirm(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: PairConfirmParams = match parse_params(&id, "pair.confirm", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if let Err(err) = parse_hex_16(&parsed.session_id) {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            &format!("invalid sessionId: {err}"),
        );
    }

    let now = SystemClock.now_unix();
    let session_id = parsed.session_id.trim().to_owned();
    match ctx
        .identity
        .confirm_pairing(&ctx.transport, &ctx.store, parsed, now)
        .await
    {
        Ok(outcome) => {
            let status = if outcome.result.saved {
                "paired"
            } else {
                "aborted"
            };
            if outcome.role == "host" {
                let stage = if outcome.result.saved {
                    format!("paired:{session_id}")
                } else {
                    "idle:".to_owned()
                };
                let _ = ctx.note_pair_stage(&stage);
            }
            ctx.engine.events().emit_pair_changed(PairChangedEvent {
                role: outcome.role.to_owned(),
                status: status.to_owned(),
                session_id: Some(session_id),
                peer_handle: outcome.result.peer_handle.clone(),
                peer_fingerprint: outcome.peer_fingerprint,
                sas_words: Vec::new(),
            });
            if let Some(alert) = outcome.security_alert {
                let _ = ctx
                    .notifier
                    .dispatch(&NotificationPayload::security_alert(&alert))
                    .await;
            }
            ok_response(id, outcome.result)
        }
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}
