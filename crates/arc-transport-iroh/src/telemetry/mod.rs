//! Route, RTT, interface classification, and transition telemetry over `iroh` 1.6.

mod cache;
mod classify;

use std::net::IpAddr;

use iroh::endpoint::{Connection, TransportAddrUsage};
use iroh::{Endpoint, TransportAddr};

pub use cache::{PathInfoSnapshot, PathTelemetry, RouteTransition};
pub(crate) use cache::{
    TelemetryCache, cached_telemetry, record_connection_telemetry, record_endpoint_telemetry,
};
pub use classify::{InterfaceSummary, RouteKind, classify_interface_addrs};
pub(crate) use classify::{classify_ip, classify_route_kind, is_lan_ip};

/// Extracts [`PathInfoSnapshot`] from an open `iroh` [`Connection`].
#[must_use]
pub fn path_info_from_connection(conn: &Connection) -> Option<PathInfoSnapshot> {
    let paths = conn.paths();
    let selected = paths
        .iter()
        .find(iroh::endpoint::Path::is_selected)
        .or_else(|| paths.iter().next())?;

    let route = classify_route_kind(selected.remote_addr());
    let rtt_ms = u32::try_from(selected.rtt().as_millis()).ok();
    let selected_addr = Some(match selected.remote_addr() {
        TransportAddr::Ip(sock) => sock.to_string(),
        TransportAddr::Relay(url) => url.to_string(),
        other => format!("{other:?}"),
    });
    Some(PathInfoSnapshot {
        route,
        route_label: route.as_str().to_owned(),
        rtt_ms,
        selected_addr,
    })
}

/// Extracts route classification and smoothed RTT from an open `iroh` [`Connection`].
#[must_use]
pub fn telemetry_from_connection(conn: &Connection) -> Option<PathTelemetry> {
    path_info_from_connection(conn).map(|info| PathTelemetry {
        route: info.route_label,
        rtt_ms: info.rtt_ms,
    })
}

/// Inspects `endpoint.remote_info(peer)` in `iroh` 1.6 and classifies the active path route.
pub async fn path_telemetry(endpoint: &Endpoint, peer: iroh::EndpointId) -> Option<PathTelemetry> {
    let info = endpoint.remote_info(peer).await?;
    let mut active_ip: Option<IpAddr> = None;
    let mut fallback_ip: Option<IpAddr> = None;
    let mut has_active_relay = false;
    let mut has_relay = false;

    for addr_info in info.addrs() {
        let is_active = matches!(addr_info.usage(), TransportAddrUsage::Active);
        match addr_info.addr() {
            TransportAddr::Ip(sock) => {
                if is_active {
                    active_ip.get_or_insert_with(|| sock.ip());
                } else {
                    fallback_ip.get_or_insert_with(|| sock.ip());
                }
            }
            TransportAddr::Relay(_) => {
                if is_active {
                    has_active_relay = true;
                } else {
                    has_relay = true;
                }
            }
            _ => {}
        }
    }

    let route = if let Some(ip) = active_ip {
        classify_ip(ip)
    } else if has_active_relay {
        "relay"
    } else if let Some(ip) = fallback_ip {
        classify_ip(ip)
    } else if has_relay {
        "relay"
    } else {
        return None;
    };

    Some(PathTelemetry {
        route: route.to_owned(),
        rtt_ms: None,
    })
}
