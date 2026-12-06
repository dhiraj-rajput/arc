//! `doctor`.

use crate::rpc::{
    DaemonContext, DoctorCheck, DoctorCheckStatus, DoctorParams, DoctorResult, JsonRpcId,
    MAX_RPC_ERROR_WIDTH, ProbeStatus, RPC_INVALID_PARAMS, err_response, ok_response,
    parse_endpoint_id, sanitize_json_text,
};

pub(in crate::rpc) async fn handle_doctor(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: DoctorParams = if params.is_null() {
        DoctorParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return err_response(
                    Some(id),
                    RPC_INVALID_PARAMS,
                    &format!("invalid doctor params: {err}"),
                );
            }
        }
    };

    let test_peer = match parsed.peer.as_deref() {
        Some(raw) => match parse_endpoint_id(raw) {
            Ok(eid) => Some(eid),
            Err(err) => return err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
        },
        None => None,
    };

    let probes = ctx.transport.doctor_probe_with_peer(test_peer).await;
    let mut ok = true;
    let checks = probes
        .into_iter()
        .map(|p| {
            let status = match p.status {
                ProbeStatus::Ok => DoctorCheckStatus::Ok,
                ProbeStatus::Warn => DoctorCheckStatus::Warn,
                ProbeStatus::Fail => {
                    ok = false;
                    DoctorCheckStatus::Fail
                }
            };
            DoctorCheck {
                name: p.name,
                status,
                detail: sanitize_json_text(&p.detail, MAX_RPC_ERROR_WIDTH),
            }
        })
        .collect();
    ok_response(id, DoctorResult { ok, checks })
}
