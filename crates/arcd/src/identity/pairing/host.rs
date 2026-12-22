//! Host (responder) side of `CPace` pairing, including symmetric host-first SAS confirmation.

use std::sync::Arc;

use anyhow::{anyhow, bail};
use arc_core::{EndpointId, encode_hex};
use arc_identity::{PairingCode, PairingResponder, fingerprint_hex, render_pairing_uri};
use arc_ipc::{PairConfirmResult, PairStartResult, PairStatusResult};
use arc_proto::WireMessage;
use arc_safety::sanitize_display;
use arc_storage::ArcStore;
use arc_transport_iroh::IrohTransport;
use tokio::sync::Notify;
use tracing::{debug, warn};

use super::{ConfirmPairingOutcome, HostPairing, PAIRING_EXCHANGE_TIMEOUT, save_merged_contact};
use crate::identity::DaemonIdentityManager;

enum HostConfirmStep {
    Rejected {
        peer_endpoint: EndpointId,
        peer_fingerprint: String,
    },
    Done(ConfirmPairingOutcome),
    Wait(Arc<Notify>),
}

impl DaemonIdentityManager {
    /// Starts a one-time `CPace` pairing responder session (`pair.start`).
    pub fn start_pairing(
        &self,
        display_override: Option<&str>,
        auto_confirm_sas: bool,
        endpoint_id_hex: &str,
        listen_addrs: Vec<String>,
        now_unix: u64,
    ) -> anyhow::Result<PairStartResult> {
        let mut guard = self.lock();
        let code = PairingCode::generate(now_unix)?;
        let code_str = code.expose_code().to_owned();
        let expires_at_unix = code.expires_at_unix;

        let record = if let Some(name) = display_override.filter(|s| !s.trim().is_empty()) {
            guard.identity.sign_device(
                guard.device.public_bytes(),
                name,
                &guard.device_name,
                now_unix,
            )
        } else {
            guard.local_record.clone()
        };

        let uri = render_pairing_uri(&code_str, endpoint_id_hex, &record.display_name);
        let responder = PairingResponder::new(code, record)?;
        guard.responder = Some(responder);
        guard.responder_expires_at_unix = expires_at_unix;
        guard.host_pairing = None;
        guard.host_auto_confirm = auto_confirm_sas;

        Ok(PairStartResult {
            code: code_str,
            uri,
            endpoint_id: endpoint_id_hex.to_owned(),
            listen_addrs,
            expires_at_unix,
        })
    }

    pub(super) fn answer_pair_init(
        &self,
        from: EndpointId,
        session_id: [u8; 16],
        cpace_msg: &[u8],
        device_record: &[u8],
        now_unix: u64,
    ) -> (WireMessage, bool) {
        let reject = |reason: String| (WireMessage::PairReject { session_id, reason }, false);
        let mut guard = self.lock();
        let Some(responder) = guard.responder.as_mut() else {
            return reject("peer is not currently accepting pairing requests".to_owned());
        };
        let step = match responder.accept_init(session_id, cpace_msg, device_record, now_unix) {
            Ok(step) => step,
            Err(err) => return reject(sanitize_display(&err.to_string(), 160)),
        };
        let local_record = match responder.local_record().to_bytes() {
            Ok(bytes) => bytes,
            Err(err) => {
                warn!(error = %err, "failed encoding local device record");
                return reject("peer could not encode its device record".to_owned());
            }
        };
        guard.host_pairing = Some(HostPairing {
            session_id,
            peer_endpoint: from,
            peer_handle: step.peer_record.handle(),
            peer_fingerprint: fingerprint_hex(&step.peer_record.identity_pub),
            sas_words: step.sas_words.to_vec(),
            verified: None,
            host_approved: false,
            aborted_reason: None,
            saved: false,
            security_alert: None,
            state_notify: Arc::new(Notify::new()),
        });
        (
            WireMessage::PairResponse {
                session_id,
                cpace_msg: step.responder_cpace_msg,
                device_record: local_record,
                confirm_mac: step.responder_confirm_mac,
            },
            true,
        )
    }

    pub(super) fn apply_pair_confirm(
        &self,
        store: &ArcStore,
        from: EndpointId,
        session_id: [u8; 16],
        confirm_mac: [u8; 32],
        sas_accepted: bool,
        now_unix: u64,
    ) -> (bool, Option<String>) {
        let mut guard = self.lock();
        let expected_match = guard
            .host_pairing
            .as_ref()
            .is_some_and(|h| h.session_id == session_id && h.peer_endpoint == from);
        if !expected_match {
            debug!("ignoring PairConfirm from unexpected peer or session");
            return (false, None);
        }
        let Some(responder) = guard.responder.as_mut() else {
            return (false, None);
        };
        let peer_record =
            match responder.finish_confirm(session_id, confirm_mac, sas_accepted, now_unix) {
                Ok(record) => record,
                Err(err) => {
                    debug!(error = %err, "responder pairing confirm failed");
                    if let Some(host) = guard.host_pairing.as_mut() {
                        if host.host_approved {
                            host.aborted_reason = Some(err.to_string());
                            host.state_notify.notify_waiters();
                        } else {
                            guard.host_pairing = None;
                        }
                    }
                    return (true, None);
                }
            };

        let should_save =
            guard.host_auto_confirm || guard.host_pairing.as_ref().is_some_and(|h| h.host_approved);
        let mut alert = None;
        let mut saved_now = false;
        if should_save {
            match save_merged_contact(&mut guard.trust, store, peer_record.clone(), now_unix) {
                Ok(maybe_alert) => {
                    // Keep responder alive until save_merged_contact succeeds.
                    guard.responder = None;
                    saved_now = true;
                    alert = maybe_alert;
                }
                Err(err) => {
                    warn!(error = %err, "failed persisting paired contact");
                }
            }
        }
        let host_waiting = guard.host_pairing.as_ref().is_some_and(|h| h.host_approved);
        if let Some(host) = guard.host_pairing.as_mut() {
            host.saved = saved_now;
            host.verified = Some(peer_record);
            if host_waiting {
                host.security_alert.clone_from(&alert);
            }
            host.state_notify.notify_waiters();
        }
        // If a host `pair.confirm` call is actively waiting, it will emit the alert itself;
        // otherwise (auto-confirm) return the alert to `inbound.rs` to dispatch immediately.
        let wire_alert = if host_waiting { None } else { alert };
        (true, wire_alert)
    }

    pub(super) fn apply_pair_reject(
        &self,
        from: EndpointId,
        session_id: [u8; 16],
        reason: &str,
    ) -> bool {
        let mut guard = self.lock();
        let matches_host = guard
            .host_pairing
            .as_ref()
            .is_some_and(|h| h.session_id == session_id && h.peer_endpoint == from);
        if !matches_host {
            return false;
        }
        if let Some(responder) = guard.responder.as_mut() {
            responder.abandon(session_id);
        }
        if let Some(host) = guard.host_pairing.as_mut() {
            if host.host_approved {
                host.aborted_reason = Some(format!("peer rejected pairing: {reason}"));
                host.state_notify.notify_waiters();
            } else {
                guard.host_pairing = None;
            }
        }
        true
    }

    /// Reports what is happening with the pairing code this daemon issued (`pair.status`).
    #[must_use]
    pub fn pairing_status(&self, now_unix: u64) -> PairStatusResult {
        let _ = self.sweep_expired_pairings(now_unix);
        let guard = self.lock();
        let Some(host) = &guard.host_pairing else {
            let status = if guard.responder.is_some() {
                "waiting"
            } else {
                "idle"
            };
            return PairStatusResult {
                status: status.to_owned(),
                ..PairStatusResult::default()
            };
        };
        let status = if host.saved {
            "paired"
        } else if host.verified.is_some() {
            "awaiting_sas"
        } else {
            "awaiting_peer"
        };
        PairStatusResult {
            status: status.to_owned(),
            session_id: Some(encode_hex(&host.session_id)),
            peer_handle: Some(host.peer_handle.clone()),
            peer_fingerprint: Some(host.peer_fingerprint.clone()),
            sas_words: host.sas_words.clone(),
        }
    }

    fn prepare_host_confirm_step(
        &self,
        store: &ArcStore,
        session_id: [u8; 16],
        accept: bool,
        now_unix: u64,
    ) -> Option<anyhow::Result<HostConfirmStep>> {
        let mut guard = self.lock();
        let matches = guard
            .host_pairing
            .as_ref()
            .is_some_and(|h| h.session_id == session_id && !h.saved);
        if !matches {
            return None;
        }
        if !accept {
            let removed = guard.host_pairing.take()?;
            guard.responder = None;
            return Some(Ok(HostConfirmStep::Rejected {
                peer_endpoint: removed.peer_endpoint,
                peer_fingerprint: removed.peer_fingerprint,
            }));
        }
        if let Some(record) = guard.host_pairing.as_ref().and_then(|h| h.verified.clone()) {
            let peer_handle = record.handle();
            let peer_fingerprint = guard
                .host_pairing
                .as_ref()
                .map(|h| h.peer_fingerprint.clone());
            let alert = match save_merged_contact(&mut guard.trust, store, record, now_unix) {
                Ok(a) => a,
                Err(err) => return Some(Err(err)),
            };
            // Keep responder alive until save_merged_contact succeeds.
            guard.responder = None;
            if let Some(host) = guard.host_pairing.as_mut() {
                host.saved = true;
            }
            return Some(Ok(HostConfirmStep::Done(ConfirmPairingOutcome {
                role: "host",
                result: PairConfirmResult {
                    saved: true,
                    peer_handle: Some(peer_handle),
                },
                peer_fingerprint,
                security_alert: alert,
            })));
        }
        let host = guard.host_pairing.as_mut()?;
        host.host_approved = true;
        Some(Ok(HostConfirmStep::Wait(Arc::clone(&host.state_notify))))
    }

    /// Applies the local host user's SAS verdict, supporting host-first confirmation by awaiting
    /// the joiner's `PairConfirm` up to [`PAIRING_EXCHANGE_TIMEOUT`].
    pub(super) async fn confirm_host_pairing(
        &self,
        transport: &IrohTransport,
        store: &ArcStore,
        session_id: [u8; 16],
        accept: bool,
        now_unix: u64,
    ) -> Option<anyhow::Result<ConfirmPairingOutcome>> {
        let step = match self.prepare_host_confirm_step(store, session_id, accept, now_unix)? {
            Ok(step) => step,
            Err(err) => return Some(Err(err)),
        };

        match step {
            HostConfirmStep::Done(outcome) => Some(Ok(outcome)),
            HostConfirmStep::Rejected {
                peer_endpoint,
                peer_fingerprint,
            } => {
                let reject_msg = WireMessage::PairReject {
                    session_id,
                    reason: "host rejected security words".to_owned(),
                };
                let _ = transport.send_wire_direct(peer_endpoint, reject_msg).await;
                Some(Ok(ConfirmPairingOutcome {
                    role: "host",
                    result: PairConfirmResult {
                        saved: false,
                        peer_handle: None,
                    },
                    peer_fingerprint: Some(peer_fingerprint),
                    security_alert: None,
                }))
            }
            HostConfirmStep::Wait(notify) => Some(
                self.wait_for_joiner_confirm(store, session_id, notify, now_unix)
                    .await,
            ),
        }
    }

    async fn wait_for_joiner_confirm(
        &self,
        store: &ArcStore,
        session_id: [u8; 16],
        notify: Arc<Notify>,
        now_unix: u64,
    ) -> anyhow::Result<ConfirmPairingOutcome> {
        let deadline = tokio::time::Instant::now().checked_add(PAIRING_EXCHANGE_TIMEOUT);
        loop {
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            {
                let mut guard = self.lock();
                let Some(host) = guard
                    .host_pairing
                    .as_ref()
                    .filter(|h| h.session_id == session_id)
                else {
                    bail!("peer rejected or cancelled pairing");
                };
                if host.saved {
                    let peer_handle = host.peer_handle.clone();
                    let peer_fingerprint = host.peer_fingerprint.clone();
                    let security_alert = guard
                        .host_pairing
                        .as_mut()
                        .and_then(|h| h.security_alert.take());
                    return Ok(ConfirmPairingOutcome {
                        role: "host",
                        result: PairConfirmResult {
                            saved: true,
                            peer_handle: Some(peer_handle),
                        },
                        peer_fingerprint: Some(peer_fingerprint),
                        security_alert,
                    });
                }
                if let Some(reason) = host.aborted_reason.clone() {
                    guard.host_pairing = None;
                    return Err(anyhow!(reason));
                }
                if let Some(record) = host.verified.clone() {
                    let peer_handle = record.handle();
                    let peer_fingerprint = host.peer_fingerprint.clone();
                    let alert = save_merged_contact(&mut guard.trust, store, record, now_unix)?;
                    guard.responder = None;
                    if let Some(h) = guard.host_pairing.as_mut() {
                        h.saved = true;
                    }
                    return Ok(ConfirmPairingOutcome {
                        role: "host",
                        result: PairConfirmResult {
                            saved: true,
                            peer_handle: Some(peer_handle),
                        },
                        peer_fingerprint: Some(peer_fingerprint),
                        security_alert: alert,
                    });
                }
            }

            let remaining = deadline.map_or(PAIRING_EXCHANGE_TIMEOUT, |d| {
                d.saturating_duration_since(tokio::time::Instant::now())
            });
            if remaining.is_zero() || tokio::time::timeout(remaining, notified).await.is_err() {
                let mut guard = self.lock();
                if let Some(host) = guard
                    .host_pairing
                    .as_mut()
                    .filter(|h| h.session_id == session_id && !h.saved)
                {
                    host.host_approved = false;
                }
                bail!("timed out waiting for peer to confirm security words");
            }
        }
    }
}
