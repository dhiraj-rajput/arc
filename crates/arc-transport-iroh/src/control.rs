//! Control-plane protocol handler and sender for `arc/1` (`arc_proto::ALPN`).

use std::sync::Arc;
use std::time::Duration;

use arc_core::EndpointId;
use arc_proto::{WireMessage, read_frame_with_timeout, write_frame};
use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh::{Endpoint, EndpointAddr, TransportAddr, address_lookup::memory::MemoryLookup};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::error::TransportError;
use crate::path_telemetry::{TelemetryCache, record_connection_telemetry};

const CONTROL_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CONTROL_READ_TIMEOUT: Duration = Duration::from_secs(30);
const CONTROL_CLOSE_GRACE: Duration = Duration::from_secs(2);

/// `iroh::protocol::ProtocolHandler` accepting `arc/1` control messages over QUIC bi-streams.
#[derive(Debug, Clone)]
pub(crate) struct ArcControlHandler {
    wire_tx: mpsc::UnboundedSender<(EndpointId, WireMessage)>,
    telemetry: Arc<TelemetryCache>,
    memory_lookup: MemoryLookup,
}

impl ArcControlHandler {
    pub(crate) const fn new(
        wire_tx: mpsc::UnboundedSender<(EndpointId, WireMessage)>,
        telemetry: Arc<TelemetryCache>,
        memory_lookup: MemoryLookup,
    ) -> Self {
        Self {
            wire_tx,
            telemetry,
            memory_lookup,
        }
    }
}

impl ProtocolHandler for ArcControlHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let from: EndpointId = *connection.remote_id().as_bytes();
        record_connection_telemetry(&self.telemetry, from, &connection);
        let ip_addrs: Vec<TransportAddr> = connection
            .paths()
            .iter()
            .filter_map(|p| match p.remote_addr() {
                TransportAddr::Ip(sock) => Some(TransportAddr::Ip(*sock)),
                _ => None,
            })
            .collect();
        if !ip_addrs.is_empty() {
            self.memory_lookup
                .add_endpoint_info(EndpointAddr::from_parts(connection.remote_id(), ip_addrs));
        }
        let (mut send, mut recv) = connection.accept_bi().await?;

        match read_frame_with_timeout(&mut recv, CONTROL_READ_TIMEOUT).await {
            Ok(msg) => {
                debug!(?from, "accepted arc/1 wire message");
                if self.wire_tx.send((from, msg)).is_err() {
                    warn!("wire receiver dropped before consuming incoming control message");
                }
                send.finish().map_err(AcceptError::from_err)?;
                // Give the remote peer a brief window to observe stream FIN before dropping `connection`.
                let _ = tokio::time::timeout(CONTROL_CLOSE_GRACE, connection.closed()).await;
                Ok(())
            }
            Err(err) => {
                warn!(error = %err, "rejected malformed or timed-out arc/1 control frame");
                connection.close(1u32.into(), b"invalid control frame");
                Err(AcceptError::from_err(err))
            }
        }
    }
}

/// Dials `peer` over `arc_proto::ALPN`, sends `message`, and awaits peer stream acknowledgment.
pub(crate) async fn send_wire_over_endpoint(
    endpoint: &Endpoint,
    peer: EndpointId,
    message: WireMessage,
    telemetry: &TelemetryCache,
) -> Result<(), TransportError> {
    message.validate()?;
    let peer_id = iroh::EndpointId::from_bytes(&peer)
        .map_err(|e| TransportError::Endpoint(format!("invalid peer endpoint id: {e}")))?;

    let conn = tokio::time::timeout(
        CONTROL_CONNECT_TIMEOUT,
        endpoint.connect(peer_id, arc_proto::ALPN),
    )
    .await
    .map_err(|_| TransportError::Endpoint("timed out connecting to peer".to_owned()))?
    .map_err(|e| TransportError::Endpoint(format!("connect failed: {e}")))?;

    record_connection_telemetry(telemetry, peer, &conn);

    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| TransportError::Stream(format!("open_bi failed: {e}")))?;

    write_frame(&mut send, &message).await?;
    send.finish()
        .map_err(|e| TransportError::Stream(format!("send finish failed: {e}")))?;

    // Wait for peer to finish reading & validating the control frame.
    let _ = tokio::time::timeout(CONTROL_READ_TIMEOUT, recv.read_to_end(16))
        .await
        .map_err(|_| TransportError::Stream("timed out waiting for control ack".to_owned()))?
        .map_err(|e| TransportError::Stream(format!("control ack stream error: {e}")))?;

    conn.close(0u32.into(), b"ok");
    Ok(())
}
