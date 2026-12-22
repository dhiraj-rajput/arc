//! Per-connection JSON-RPC 2.0 dispatch, panic isolation, and notification streaming.

mod approvals;
mod benchmark;
mod config;
mod connection;
mod contacts;
mod context;
mod daemon_service;
mod errors;
mod offers;
mod pairing;
mod system;
mod transfer;

use std::sync::Arc;

use arc_ipc::{
    JSONRPC_VERSION, JsonRpcErrorResponse, JsonRpcId, JsonRpcRequest, JsonRpcSuccessResponse,
    RPC_INVALID_PARAMS, RPC_METHOD_NOT_FOUND, ShutdownResult,
};
use arc_safety::sanitize_json_text;
use arc_transport_iroh::NetworkMode;
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use connection::handle_connection;
pub use context::{DaemonContext, DaemonEngine};
pub use transfer::accept_offer_and_quarantine;
pub(crate) use transfer::{deliver_offer, resume_interrupted_downloads};

use approvals::{handle_approvals_list, handle_approvals_respond};
use benchmark::handle_benchmark_run;
pub(crate) use config::{
    CONFIG_MAX_DOWNLOAD_BPS, CONFIG_MAX_UPLOAD_BPS, apply_live_transport_config,
};
use config::{handle_config_get, handle_config_set};
use contacts::{
    handle_contacts_list, handle_contacts_presence, handle_contacts_revoke, handle_contacts_trust,
};
use daemon_service::{handle_daemon_install, handle_daemon_uninstall};
use errors::rpc_code;
use offers::{
    handle_offers_accept, handle_offers_decline, handle_offers_list, handle_offers_manifest,
};
use pairing::{
    handle_pair_confirm, handle_pair_join, handle_pair_start, handle_pair_status, handle_whoami,
};
use system::{handle_events_replay, handle_handshake, handle_status};
use transfer::{
    handle_cancel, handle_doctor, handle_get, handle_history, handle_pause, handle_recv,
    handle_resume, handle_send, handle_transfers_list, handle_verify,
};

pub(super) const MAX_RPC_ERROR_WIDTH: usize = 256;
pub(super) const MAX_RPC_PATH_WIDTH: usize = 4096;

/// Dispatches one JSON-RPC 2.0 request directly in-process (used by `crates/arc-ffi` on mobile).
pub async fn dispatch_in_process(
    ctx: &Arc<DaemonContext>,
    req: JsonRpcRequest<serde_json::Value>,
) -> serde_json::Value {
    dispatch_request(ctx, req).await
}

pub(super) async fn dispatch_request(
    ctx: &Arc<DaemonContext>,
    req: JsonRpcRequest<serde_json::Value>,
) -> serde_json::Value {
    let id = req.id;
    let params = req.params.unwrap_or(serde_json::Value::Null);

    match req.method.as_str() {
        "handshake" => handle_handshake(ctx, id, params),
        "status" => handle_status(ctx, id),
        "doctor" => handle_doctor(ctx, id, params).await,
        "benchmark.run" => handle_benchmark_run(id, params).await,
        "send" => handle_send(ctx, id, params).await,
        "get" => handle_get(ctx, id, params).await,
        "recv" => handle_recv(ctx, id, params).await,
        "verify" => handle_verify(ctx, id, params).await,
        "history" => handle_history(ctx, id, params).await,
        "transfers.list" => handle_transfers_list(ctx, id),
        "cancel" => handle_cancel(ctx, id, params).await,
        "pause" => handle_pause(ctx, id, params).await,
        "resume" => handle_resume(ctx, id, params).await,
        "identity.whoami" => handle_whoami(ctx, id),
        "pair.start" => handle_pair_start(ctx, id, params),
        "pair.status" => handle_pair_status(ctx, id),
        "pair.join" => handle_pair_join(ctx, id, params).await,
        "pair.confirm" => handle_pair_confirm(ctx, id, params).await,
        "contacts.list" => handle_contacts_list(ctx, id),
        "contacts.trust" => handle_contacts_trust(ctx, id, params).await,
        "contacts.revoke" => handle_contacts_revoke(ctx, id, params).await,
        "contacts.presence" => handle_contacts_presence(ctx, id, params).await,
        "offers.list" => handle_offers_list(ctx, id),
        "offers.manifest" => handle_offers_manifest(ctx, id, params).await,
        "offers.accept" => handle_offers_accept(ctx, id, params).await,
        "offers.decline" => handle_offers_decline(ctx, id, params).await,
        "approvals.list" => handle_approvals_list(ctx, id),
        "approvals.respond" => handle_approvals_respond(ctx, id, params),
        "config.get" => handle_config_get(ctx, id, params).await,
        "config.set" => handle_config_set(ctx, id, params).await,
        "daemon.install" => handle_daemon_install(ctx, id, params).await,
        "daemon.uninstall" => handle_daemon_uninstall(id, params).await,
        "events.replay" => handle_events_replay(ctx, id, params),
        "shutdown" | "stop" => {
            let resp = ok_response(id, ShutdownResult { stopping: true });
            ctx.request_shutdown();
            resp
        }
        other => err_response(
            Some(id),
            RPC_METHOD_NOT_FOUND,
            &format!("method not found: {other}"),
        ),
    }
}

pub(super) fn parse_params<T: DeserializeOwned>(
    id: &JsonRpcId,
    method: &str,
    params: serde_json::Value,
) -> Result<T, serde_json::Value> {
    serde_json::from_value(params).map_err(|err| {
        err_response(
            Some(id.clone()),
            RPC_INVALID_PARAMS,
            &format!("invalid {method} params: {err}"),
        )
    })
}

pub(super) fn parse_optional_params<T: DeserializeOwned + Default>(
    id: &JsonRpcId,
    method: &str,
    params: serde_json::Value,
) -> Result<T, serde_json::Value> {
    parse_params_or(id, method, params, T::default)
}

pub(super) fn parse_params_or<T: DeserializeOwned>(
    id: &JsonRpcId,
    method: &str,
    params: serde_json::Value,
    fallback: impl FnOnce() -> T,
) -> Result<T, serde_json::Value> {
    if params.is_null() {
        Ok(fallback())
    } else {
        parse_params(id, method, params)
    }
}

/// A running daemon has one network setup, so per-request flags can only assert it.
pub(super) fn validate_mode_flags(
    ctx: &DaemonContext,
    lan_only: Option<bool>,
    force_relay: Option<bool>,
    relay_url: Option<&str>,
) -> Result<(), &'static str> {
    if lan_only == Some(true) && force_relay == Some(true) {
        return Err("cannot combine --lan-only and --force-relay");
    }
    if force_relay == Some(true) && ctx.mode != NetworkMode::ForceRelay {
        return Err(
            "daemon is not in --force-relay mode; run `arc daemon stop`, then `arc daemon start --force-relay`",
        );
    }
    if lan_only == Some(true) && ctx.mode != NetworkMode::LanOnly {
        return Err(
            "daemon is not in --lan-only mode; run `arc daemon stop`, then `arc daemon start --lan-only`",
        );
    }
    if let Some(url) = relay_url
        && !ctx
            .transport
            .relay_urls()
            .iter()
            .any(|known| known.trim_end_matches('/') == url.trim_end_matches('/'))
    {
        return Err(
            "daemon is not using that relay; run `arc daemon stop`, then `arc daemon start --relay-url <url>`",
        );
    }
    Ok(())
}

pub(super) fn ok_response<T: Serialize>(id: JsonRpcId, result: T) -> serde_json::Value {
    serde_json::to_value(JsonRpcSuccessResponse {
        jsonrpc: JSONRPC_VERSION.to_owned(),
        id,
        result,
    })
    .unwrap_or(serde_json::Value::Null)
}

pub(super) fn core_error_response(id: JsonRpcId, err: &arc_core::CoreError) -> serde_json::Value {
    err_response(Some(id), rpc_code(err), &err.to_string())
}

pub(super) fn err_response(id: Option<JsonRpcId>, code: i32, message: &str) -> serde_json::Value {
    let safe_msg = sanitize_json_text(message, MAX_RPC_ERROR_WIDTH);
    serde_json::to_value(JsonRpcErrorResponse::new(id, code, safe_msg, None))
        .unwrap_or(serde_json::Value::Null)
}
