//! `daemon.install` and `daemon.uninstall` RPC handlers.

use std::path::PathBuf;

use arc_ipc::{DaemonServiceParams, DaemonServiceResult, JsonRpcId, RPC_INTERNAL_ERROR};

use super::{DaemonContext, err_response, ok_response, parse_optional_params};
use crate::service::{install_service, resolve_daemon_exe, uninstall_service};

pub(super) async fn handle_daemon_install(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: DaemonServiceParams = match parse_optional_params(&id, "daemon.install", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };

    let exe = resolve_daemon_exe();
    let data_dir = ctx.data_dir.clone();
    let root = parsed.config_root.as_deref().map(PathBuf::from);
    let dry_run = parsed.dry_run.unwrap_or(false);

    match tokio::task::spawn_blocking(move || {
        install_service(&exe, &data_dir, root.as_deref(), dry_run)
    })
    .await
    {
        Ok(Ok(out)) => ok_response(
            id,
            DaemonServiceResult {
                action: out.action,
                service_path: out.service_path.to_string_lossy().into_owned(),
                installed: out.installed,
                detail: out.detail,
            },
        ),
        Ok(Err(err)) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
        Err(join_err) => err_response(
            Some(id),
            RPC_INTERNAL_ERROR,
            &format!("daemon.install task failed: {join_err}"),
        ),
    }
}

pub(super) async fn handle_daemon_uninstall(
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: DaemonServiceParams = match parse_optional_params(&id, "daemon.uninstall", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let root = parsed.config_root.as_deref().map(PathBuf::from);
    let dry_run = parsed.dry_run.unwrap_or(false);

    match tokio::task::spawn_blocking(move || uninstall_service(root.as_deref(), dry_run)).await {
        Ok(Ok(out)) => ok_response(
            id,
            DaemonServiceResult {
                action: out.action,
                service_path: out.service_path.to_string_lossy().into_owned(),
                installed: out.installed,
                detail: out.detail,
            },
        ),
        Ok(Err(err)) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
        Err(join_err) => err_response(
            Some(id),
            RPC_INTERNAL_ERROR,
            &format!("daemon.uninstall task failed: {join_err}"),
        ),
    }
}
