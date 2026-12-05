//! daemon.install / daemon.uninstall RPC handlers.

use super::{
    DaemonContext, DaemonServiceParams, DaemonServiceResult, JsonRpcId, PathBuf,
    RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS, err_response, install_service, ok_response,
    uninstall_service,
};

pub(super) fn handle_daemon_install(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: DaemonServiceParams = if params.is_null() {
        DaemonServiceParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return err_response(
                    Some(id),
                    RPC_INVALID_PARAMS,
                    &format!("invalid daemon.install params: {err}"),
                );
            }
        }
    };

    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("arcd"));
    let root = parsed.config_root.as_deref().map(PathBuf::from);
    match install_service(
        &exe,
        &ctx.data_dir,
        root.as_deref(),
        parsed.dry_run.unwrap_or(false),
    ) {
        Ok(out) => ok_response(
            id,
            DaemonServiceResult {
                action: out.action,
                service_path: out.service_path.to_string_lossy().into_owned(),
                installed: out.installed,
                detail: out.detail,
            },
        ),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

pub(super) fn handle_daemon_uninstall(
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: DaemonServiceParams = if params.is_null() {
        DaemonServiceParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return err_response(
                    Some(id),
                    RPC_INVALID_PARAMS,
                    &format!("invalid daemon.uninstall params: {err}"),
                );
            }
        }
    };
    let root = parsed.config_root.as_deref().map(PathBuf::from);
    match uninstall_service(root.as_deref(), parsed.dry_run.unwrap_or(false)) {
        Ok(out) => ok_response(
            id,
            DaemonServiceResult {
                action: out.action,
                service_path: out.service_path.to_string_lossy().into_owned(),
                installed: out.installed,
                detail: out.detail,
            },
        ),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}
