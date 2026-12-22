//! Active and cached peer path probing for `arc doctor --peer`.

use std::time::Duration;

use arc_core::{EndpointId, ProbeCheck, ProbeStatus};
use iroh::Endpoint;

use crate::telemetry::{
    PathInfoSnapshot, PathTelemetry, RouteKind, TelemetryCache, path_info_from_connection,
    path_telemetry, record_endpoint_telemetry,
};

const DOCTOR_PEER_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) async fn check_test_peer(
    endpoint: &Endpoint,
    telemetry: &TelemetryCache,
    peer: EndpointId,
) -> ProbeCheck {
    let Ok(iroh_peer) = iroh::EndpointId::from_bytes(&peer) else {
        return ProbeCheck {
            name: "test_peer".to_owned(),
            status: ProbeStatus::Fail,
            detail: "invalid 32-byte test peer endpoint ID".to_owned(),
        };
    };

    if let Some(snapshot) = probe_peer_over_endpoint(endpoint, telemetry, peer, iroh_peer).await {
        let rtt = snapshot
            .rtt_ms
            .map_or_else(|| "unknown".to_owned(), |ms| format!("{ms}ms"));
        return ProbeCheck {
            name: "test_peer".to_owned(),
            status: ProbeStatus::Ok,
            detail: format!(
                "peer={}, route={}, rtt={rtt}{}",
                iroh_peer.fmt_short(),
                snapshot.route_label,
                route_advice(&snapshot.route_label),
            ),
        };
    }

    if let Some(tel) = path_telemetry(endpoint, iroh_peer).await {
        let rtt = tel
            .rtt_ms
            .map_or_else(|| "unknown".to_owned(), |ms| format!("{ms}ms"));
        ProbeCheck {
            name: "test_peer".to_owned(),
            status: ProbeStatus::Ok,
            detail: format!(
                "peer={}, route={}, rtt={rtt}{}",
                iroh_peer.fmt_short(),
                tel.route,
                route_advice(&tel.route),
            ),
        }
    } else {
        ProbeCheck {
            name: "test_peer".to_owned(),
            status: ProbeStatus::Warn,
            detail: format!(
                "peer={}, route=unknown (unreachable within {}s and no cached path info)",
                iroh_peer.fmt_short(),
                DOCTOR_PEER_PROBE_TIMEOUT.as_secs()
            ),
        }
    }
}

async fn probe_peer_over_endpoint(
    endpoint: &Endpoint,
    telemetry: &TelemetryCache,
    peer: EndpointId,
    iroh_peer: iroh::EndpointId,
) -> Option<PathInfoSnapshot> {
    let conn = tokio::time::timeout(
        DOCTOR_PEER_PROBE_TIMEOUT,
        endpoint.connect(iroh_peer, arc_proto::ALPN),
    )
    .await
    .ok()?
    .ok()?;

    let snapshot = path_info_from_connection(&conn).unwrap_or(PathInfoSnapshot {
        route: RouteKind::DirectInternet,
        route_label: "direct · internet".to_owned(),
        rtt_ms: None,
        selected_addr: None,
    });
    record_endpoint_telemetry(
        telemetry,
        peer,
        PathTelemetry {
            route: snapshot.route_label.clone(),
            rtt_ms: snapshot.rtt_ms,
        },
    );
    conn.close(0u32.into(), b"probe");
    Some(snapshot)
}

fn route_advice(route: &str) -> &'static str {
    if route.contains("relay") {
        ", relayed: slower than direct; a global IPv6 address on both sides or a forwarded UDP port (--port) makes it direct"
    } else {
        ", direct"
    }
}
