//! Factual network diagnostics for `arc doctor` (`arc_core::Transport::doctor_probe`, §5.5).

mod local;
mod network;
mod peer;

use arc_core::{EndpointId, ProbeCheck};
use iroh::Endpoint;

use crate::config::NetworkMode;
use crate::telemetry::TelemetryCache;
use local::{check_endpoint, check_interfaces, check_mdns, check_outbound_udp, check_udp_gso_gro};
use network::{check_direct_path, check_relay};
use peer::check_test_peer;

/// Observed mDNS address lookup initialization state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MdnsState {
    /// mDNS lookup bound and attached to the endpoint.
    Bound { advertise: bool },
    /// mDNS lookup disabled by configuration.
    Disabled,
    /// mDNS bind failed in this environment (e.g. restricted container multicast).
    BindFailed(String),
}

/// Settings the probe reports on, besides what the endpoint itself knows.
pub(crate) struct DoctorSettings<'a> {
    pub(crate) mode: NetworkMode,
    pub(crate) configured_relays: &'a [String],
    pub(crate) relay_token_set: bool,
    pub(crate) public_relay_fallback: bool,
    pub(crate) port: Option<u16>,
    pub(crate) probe_relay: bool,
}

pub(crate) async fn run_doctor_probe(
    endpoint: &Endpoint,
    mdns_state: &MdnsState,
    telemetry: &TelemetryCache,
    settings: &DoctorSettings<'_>,
    test_peer: Option<EndpointId>,
) -> Vec<ProbeCheck> {
    let mode = settings.mode;
    let bound = endpoint.bound_sockets();
    let addr = endpoint.addr();

    let mut checks = vec![
        check_endpoint(endpoint, mode, &bound),
        check_interfaces(&addr, &bound, mode),
        check_outbound_udp(mode),
        check_mdns(mdns_state, mode),
        check_relay(endpoint, &addr, settings).await,
        check_direct_path(settings),
        check_udp_gso_gro(),
    ];

    if let Some(peer_id) = test_peer {
        checks.push(check_test_peer(endpoint, telemetry, peer_id).await);
    }

    checks
}
