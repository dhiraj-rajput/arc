//! Control-plane protocol handler and sender for `arc/1` (`arc_proto::ALPN`).

use std::sync::Arc;
use std::time::Duration;

use arc_core::EndpointId;
use arc_proto::{WireMessage, read_frame_with_timeout, write_frame};
use iroh::endpoint::{Connection, ConnectionError};
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh::{Endpoint, EndpointAddr, TransportAddr, address_lookup::memory::MemoryLookup};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::error::TransportError;
use crate::telemetry::{
    RouteKind, TelemetryCache, path_info_from_connection, record_connection_telemetry,
};

/// Bounded capacity for incoming `arc/1` control messages.
pub(crate) const WIRE_CHANNEL_CAPACITY: usize = 256;

const CONTROL_ACCEPT_TIMEOUT: Duration = Duration::from_secs(10);
const CONTROL_READ_TIMEOUT: Duration = Duration::from_secs(30);
const CONTROL_CLOSE_GRACE: Duration = Duration::from_secs(2);

/// `iroh::protocol::ProtocolHandler` accepting `arc/1` control messages over QUIC bi-streams.
#[derive(Debug, Clone)]
pub(crate) struct ArcControlHandler {
    wire_tx: mpsc::Sender<(EndpointId, WireMessage)>,
    telemetry: Arc<TelemetryCache>,
    memory_lookup: MemoryLookup,
}

impl ArcControlHandler {
    pub(crate) const fn new(
        wire_tx: mpsc::Sender<(EndpointId, WireMessage)>,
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
        let addrs: Vec<TransportAddr> = connection
            .paths()
            .iter()
            .filter_map(|p| match p.remote_addr() {
                TransportAddr::Ip(sock) => Some(TransportAddr::Ip(*sock)),
                TransportAddr::Relay(url) => Some(TransportAddr::Relay(url.clone())),
                _ => None,
            })
            .collect();
        if !addrs.is_empty() {
            self.memory_lookup
                .add_endpoint_info(EndpointAddr::from_parts(connection.remote_id(), addrs));
        }

        let (mut send, mut recv) =
            match tokio::time::timeout(CONTROL_ACCEPT_TIMEOUT, connection.accept_bi()).await {
                Ok(Ok(streams)) => streams,
                Ok(Err(ConnectionError::ApplicationClosed(close)))
                    if close.error_code == 0u32.into() && close.reason.as_ref() == b"probe" =>
                {
                    return Ok(());
                }
                Ok(Err(err)) => return Err(AcceptError::from_err(err)),
                Err(_) => {
                    connection.close(1u32.into(), b"accept timeout");
                    return Err(AcceptError::from_err(TransportError::Stream(
                        "timed out waiting for control bi-stream".to_owned(),
                    )));
                }
            };

        match read_frame_with_timeout(&mut recv, CONTROL_READ_TIMEOUT).await {
            Ok(msg) => {
                debug!(?from, "accepted arc/1 wire message");
                match tokio::time::timeout(CONTROL_ACCEPT_TIMEOUT, self.wire_tx.send((from, msg)))
                    .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => {
                        warn!("wire receiver dropped before consuming incoming control message");
                    }
                    Err(_) => {
                        warn!("wire receiver backpressured; dropping incoming control message");
                    }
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
///
/// When `require_lan` is `true`, verifies the selected path is [`RouteKind::DirectLan`] before
/// transmitting any wire bytes.
pub(crate) async fn send_wire_over_endpoint(
    endpoint: &Endpoint,
    peer: EndpointId,
    message: WireMessage,
    telemetry: &TelemetryCache,
    connect_timeout: Duration,
    require_lan: bool,
) -> Result<(), TransportError> {
    message.validate()?;
    let peer_id = iroh::EndpointId::from_bytes(&peer)
        .map_err(|e| TransportError::Endpoint(format!("invalid peer endpoint id: {e}")))?;

    let conn = tokio::time::timeout(connect_timeout, endpoint.connect(peer_id, arc_proto::ALPN))
        .await
        .map_err(|_| TransportError::Endpoint("timed out connecting to peer".to_owned()))?
        .map_err(|e| TransportError::Endpoint(format!("connect failed: {e}")))?;

    record_connection_telemetry(telemetry, peer, &conn);

    if require_lan
        && let Some(info) = path_info_from_connection(&conn)
        && info.route != RouteKind::DirectLan
    {
        conn.close(1u32.into(), b"lan-only");
        return Err(TransportError::Endpoint(format!(
            "cannot satisfy --lan-only: peer connected over non-LAN route ({})",
            info.route_label
        )));
    }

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
