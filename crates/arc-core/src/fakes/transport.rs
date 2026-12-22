//! Deterministic in-memory [`Transport`] for unit and simulation tests.

use std::sync::{Arc, Mutex};

use arc_proto::WireMessage;

use crate::error::CoreError;
use crate::traits::{BoxFuture, EndpointId, OfferId, ProbeCheck, ProbeStatus, Transport};

/// Recorded wire message transmitted through [`FakeTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentWire {
    /// Target peer endpoint ID.
    pub peer: EndpointId,
    /// Wire message payload.
    pub message: WireMessage,
    /// Whether LAN-only mode was requested.
    pub lan_only: bool,
}

#[derive(Debug)]
struct FakeTransportState {
    sent: Vec<SentWire>,
    accepted: Vec<(EndpointId, OfferId, Option<Vec<usize>>)>,
    probe_checks: Vec<ProbeCheck>,
    fail_send: Option<String>,
    lan_only: bool,
}

/// Deterministic in-memory [`Transport`] for unit and simulation tests.
#[derive(Debug, Clone)]
pub struct FakeTransport {
    endpoint_id: EndpointId,
    inner: Arc<Mutex<FakeTransportState>>,
}

impl FakeTransport {
    /// Creates a fake transport with the given 32-byte `endpoint_id`.
    #[must_use]
    pub fn new(endpoint_id: EndpointId) -> Self {
        Self {
            endpoint_id,
            inner: Arc::new(Mutex::new(FakeTransportState {
                sent: Vec::new(),
                accepted: Vec::new(),
                probe_checks: vec![ProbeCheck {
                    name: "fake_transport".to_owned(),
                    status: ProbeStatus::Ok,
                    detail: "in-memory transport ready".to_owned(),
                }],
                fail_send: None,
                lan_only: false,
            })),
        }
    }

    /// Configures whether this transport advertises LAN-only mode.
    pub fn set_lan_only(&self, lan_only: bool) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.lan_only = lan_only;
    }

    /// Injects an error on subsequent `send_wire` calls (pass `None` to clear).
    pub fn set_send_failure(&self, err: Option<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.fail_send = err;
    }

    /// Overrides returned [`ProbeCheck`] items for `doctor_probe`.
    pub fn set_probe_checks(&self, checks: Vec<ProbeCheck>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.probe_checks = checks;
    }

    /// Returns all wire messages sent via this transport.
    #[must_use]
    pub fn sent_wires(&self) -> Vec<SentWire> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.sent.clone()
    }

    /// Returns all accepted offer calls recorded on this transport.
    #[must_use]
    pub fn accepted_offers(&self) -> Vec<(EndpointId, OfferId, Option<Vec<usize>>)> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.accepted.clone()
    }
}

impl Transport for FakeTransport {
    fn endpoint_id(&self) -> EndpointId {
        self.endpoint_id
    }

    fn is_lan_only(&self) -> bool {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.lan_only
    }

    fn send_wire(
        &self,
        peer: EndpointId,
        message: WireMessage,
        lan_only: bool,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(msg) = &guard.fail_send {
                return Err(CoreError::Transport(msg.clone()));
            }
            guard.sent.push(SentWire {
                peer,
                message,
                lan_only,
            });
            Ok(())
        })
    }

    fn accept_offer(
        &self,
        peer: EndpointId,
        offer_id: OfferId,
        selection: Option<Vec<usize>>,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.accepted.push((peer, offer_id, selection));
            Ok(())
        })
    }

    fn doctor_probe(&self) -> BoxFuture<'_, Result<Vec<ProbeCheck>, CoreError>> {
        Box::pin(async move {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(guard.probe_checks.clone())
        })
    }
}
