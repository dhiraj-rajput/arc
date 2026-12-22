//! Telemetry subscriptions, active peer probing, and `doctor` diagnostics on [`IrohTransport`].

use std::time::Duration;

use arc_core::{EndpointId, ProbeCheck, UploadReport};
use tokio::sync::broadcast;

use crate::doctor::{DoctorSettings, run_doctor_probe};
use crate::error::TransportError;
use crate::telemetry::{
    PathInfoSnapshot, PathTelemetry, RouteKind, RouteTransition, cached_telemetry,
    path_info_from_connection, path_telemetry, record_endpoint_telemetry,
};
use crate::transport::IrohTransport;

impl IrohTransport {
    /// Subscribes to live peer route transitions (`RouteTransition`, including relay → direct upgrades).
    #[must_use]
    pub fn subscribe_route_changes(&self) -> broadcast::Receiver<RouteTransition> {
        self.inner.peer_telemetry.subscribe()
    }

    /// Subscribes to reports of what peers download from this node.
    #[must_use]
    pub fn subscribe_uploads(&self) -> broadcast::Receiver<UploadReport> {
        self.inner.uploads.subscribe()
    }

    /// Returns cached route/RTT telemetry for `peer` observed on recent connections.
    #[must_use]
    pub fn cached_peer_telemetry(&self, peer: EndpointId) -> Option<PathTelemetry> {
        cached_telemetry(&self.inner.peer_telemetry, peer)
    }

    /// Queries `endpoint.remote_info` for `peer`, merges any cached RTT, and returns [`PathTelemetry`].
    pub async fn peer_path_telemetry(&self, peer: EndpointId) -> Option<PathTelemetry> {
        let cached = self.cached_peer_telemetry(peer);
        let Ok(peer_id) = iroh::EndpointId::from_bytes(&peer) else {
            return cached;
        };
        if let Some(tel) = path_telemetry(&self.inner.endpoint, peer_id).await {
            record_endpoint_telemetry(&self.inner.peer_telemetry, peer, tel);
            return self.cached_peer_telemetry(peer);
        }
        cached
    }

    /// Explicitly probes `peer` over `arc/1` within `timeout` and returns the selected [`PathInfoSnapshot`].
    pub async fn probe_peer_path(
        &self,
        peer: EndpointId,
        timeout: Duration,
    ) -> Result<PathInfoSnapshot, TransportError> {
        let peer_id = iroh::EndpointId::from_bytes(&peer)
            .map_err(|e| TransportError::Endpoint(format!("invalid peer endpoint id: {e}")))?;
        let conn = tokio::time::timeout(
            timeout,
            self.inner.endpoint.connect(peer_id, arc_proto::ALPN),
        )
        .await
        .map_err(|_| TransportError::Endpoint("timed out probing peer path".to_owned()))?
        .map_err(|e| TransportError::Endpoint(format!("peer path probe connect failed: {e}")))?;

        let snapshot = path_info_from_connection(&conn).unwrap_or(PathInfoSnapshot {
            route: RouteKind::DirectInternet,
            route_label: "direct · internet".to_owned(),
            rtt_ms: None,
            selected_addr: None,
        });
        record_endpoint_telemetry(
            &self.inner.peer_telemetry,
            peer,
            PathTelemetry {
                route: snapshot.route_label.clone(),
                rtt_ms: snapshot.rtt_ms,
            },
        );
        conn.close(0u32.into(), b"probe");
        Ok(snapshot)
    }

    /// Runs `doctor` diagnostics, optionally probing `test_peer` and optionally probing relays.
    pub async fn doctor_probe(
        &self,
        test_peer: Option<EndpointId>,
        probe_relay: bool,
    ) -> Vec<ProbeCheck> {
        run_doctor_probe(
            &self.inner.endpoint,
            &self.inner.mdns_state,
            &self.inner.peer_telemetry,
            &DoctorSettings {
                mode: self.inner.mode,
                configured_relays: &self.inner.relay_urls,
                relay_token_set: self.inner.relay_token_set,
                public_relay_fallback: self.inner.public_relay_fallback,
                port: self.inner.port,
                probe_relay,
            },
            test_peer,
        )
        .await
    }

    /// Runs `doctor` diagnostics with relay probing enabled, optionally checking `test_peer`.
    pub async fn doctor_probe_with_peer(&self, test_peer: Option<EndpointId>) -> Vec<ProbeCheck> {
        self.doctor_probe(test_peer, true).await
    }
}
