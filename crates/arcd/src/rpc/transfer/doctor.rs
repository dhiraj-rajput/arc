//! `doctor` network diagnostics RPC handler.

use arc_core::{ProbeStatus, parse_endpoint_id};
use arc_ipc::{
    DoctorCheck, DoctorCheckStatus, DoctorParams, DoctorResult, JsonRpcId, RPC_INVALID_PARAMS,
};
use arc_safety::sanitize_json_text;

use crate::rpc::{
    DaemonContext, MAX_RPC_ERROR_WIDTH, err_response, ok_response, parse_optional_params,
};

pub(in crate::rpc) async fn handle_doctor(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: DoctorParams = match parse_optional_params(&id, "doctor", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };

    let test_peer = match parsed.peer.as_deref() {
        Some(raw) => match parse_endpoint_id(raw) {
            Ok(eid) => Some(eid),
            Err(err) => return err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
        },
        None => None,
    };

    let probe_relay = parsed.probe_relay.unwrap_or(true);
    let probes = ctx.transport.doctor_probe(test_peer, probe_relay).await;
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
