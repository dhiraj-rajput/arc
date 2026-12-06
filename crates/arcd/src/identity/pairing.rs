//! Over-QUIC `CPace` pairing, for both the hosting and the joining device.

use super::{DaemonIdentityManager, parse_hex_16};
use anyhow::{Context, anyhow, bail};
use arc_core::{EndpointId, encode_hex, parse_endpoint_id};
use arc_identity::{
    DeviceRecord, PairingCode, PairingInitiator, PairingResponder, TrustStore, fingerprint_hex,
    render_pairing_uri,
};
use arc_ipc::{
    PairConfirmParams, PairConfirmResult, PairJoinParams, PairJoinResult, PairStartResult,
    PairStatusResult,
};
use arc_proto::WireMessage;
use arc_safety::sanitize_display;
use arc_storage::ArcStore;
use arc_transport_iroh::IrohTransport;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::sync::oneshot;
use tracing::{debug, warn};

const PAIRING_EXCHANGE_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) struct PendingInitiatorConfirm {
    pub(super) peer_endpoint: EndpointId,
    pub(super) verification: arc_identity::InitiatorVerification,
}

/// A peer that used our pairing code, until the local user has compared the security words.
pub(super) struct HostPairing {
    pub(super) session_id: [u8; 16],
    pub(super) peer_handle: String,
    pub(super) peer_fingerprint: String,
    pub(super) sas_words: Vec<String>,
    /// Set once the peer has proved it knows the code and confirmed the words.
    pub(super) verified: Option<DeviceRecord>,
    pub(super) saved: bool,
}

fn save_merged_contact(
    trust: &mut TrustStore,
    store: &ArcStore,
    peer_record: DeviceRecord,
    now_unix: u64,
) -> anyhow::Result<()> {
    let identity_pub = peer_record.identity_pub;
    let _outcome = trust.merge_device_record(peer_record, now_unix)?;
    if let Some(contact) = trust.get(&identity_pub) {
        store.upsert_contact_blob(&identity_pub, &contact.to_bytes()?)?;
    }
    Ok(())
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

    /// Handles an incoming `arc/1` message if it is a `CPace` pairing frame (`true` = consumed).
    pub async fn handle_pairing_wire(
        &self,
        transport: &IrohTransport,
        store: &ArcStore,
        from: EndpointId,
        msg: &WireMessage,
        now_unix: u64,
    ) -> bool {
        match msg {
            WireMessage::PairInit {
                session_id,
                cpace_msg,
                device_record,
            } => {
                let response =
                    self.answer_pair_init(*session_id, cpace_msg, device_record, now_unix);
                if let Err(err) = transport.send_wire_direct(from, response).await {
                    debug!(error = %err, "failed sending PairResponse/PairReject");
                }
                true
            }
            WireMessage::PairConfirm {
                session_id,
                confirm_mac,
                sas_accepted,
            } => {
                self.apply_pair_confirm(store, *session_id, *confirm_mac, *sas_accepted, now_unix);
                true
            }
            WireMessage::PairResponse { session_id, .. }
            | WireMessage::PairReject { session_id, .. } => {
                let waiter = {
                    let mut guard = self.lock();
                    // A reject from the joining side means it could not verify our answer.
                    if matches!(msg, WireMessage::PairReject { .. })
                        && let Some(responder) = guard.responder.as_mut()
                    {
                        responder.abandon(*session_id);
                    }
                    guard.waiters.remove(session_id)
                };
                if let Some(tx) = waiter {
                    let _ = tx.send(msg.clone());
                }
                true
            }
            WireMessage::Hello { .. }
            | WireMessage::Offer(_)
            | WireMessage::OfferReply { .. }
            | WireMessage::Cancel { .. } => false,
        }
    }

    fn answer_pair_init(
        &self,
        session_id: [u8; 16],
        cpace_msg: &[u8],
        device_record: &[u8],
        now_unix: u64,
    ) -> WireMessage {
        let reject = |reason: String| WireMessage::PairReject { session_id, reason };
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
            peer_handle: step.peer_record.handle(),
            peer_fingerprint: fingerprint_hex(&step.peer_record.identity_pub),
            sas_words: step.sas_words.to_vec(),
            verified: None,
            saved: false,
        });
        WireMessage::PairResponse {
            session_id,
            cpace_msg: step.responder_cpace_msg,
            device_record: local_record,
            confirm_mac: step.responder_confirm_mac,
        }
    }

    fn apply_pair_confirm(
        &self,
        store: &ArcStore,
        session_id: [u8; 16],
        confirm_mac: [u8; 32],
        sas_accepted: bool,
        now_unix: u64,
    ) {
        let mut guard = self.lock();
        let Some(responder) = guard.responder.as_mut() else {
            return;
        };
        let peer_record =
            match responder.finish_confirm(session_id, confirm_mac, sas_accepted, now_unix) {
                Ok(record) => record,
                Err(err) => {
                    debug!(error = %err, "responder pairing confirm failed");
                    guard.host_pairing = None;
                    return;
                }
            };
        guard.responder = None;
        let auto_confirm = guard.host_auto_confirm;
        if auto_confirm
            && let Err(err) =
                save_merged_contact(&mut guard.trust, store, peer_record.clone(), now_unix)
        {
            warn!(error = %err, "failed persisting paired contact");
            return;
        }
        if let Some(host) = guard.host_pairing.as_mut() {
            host.saved = auto_confirm;
            host.verified = Some(peer_record);
        }
    }

    /// Reports what is happening with the pairing code this daemon issued (`pair.status`).
    #[must_use]
    pub fn pairing_status(&self) -> PairStatusResult {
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

    /// Applies the local user's verdict on a pairing this daemon hosted.
    fn confirm_host_pairing(
        &self,
        store: &ArcStore,
        session_id: [u8; 16],
        accept: bool,
        now_unix: u64,
    ) -> Option<anyhow::Result<PairConfirmResult>> {
        let mut guard = self.lock();
        let host = guard
            .host_pairing
            .as_ref()
            .filter(|h| h.session_id == session_id && !h.saved)?;
        if !accept {
            guard.host_pairing = None;
            guard.responder = None;
            return Some(Ok(PairConfirmResult {
                saved: false,
                peer_handle: None,
            }));
        }
        let Some(record) = host.verified.clone() else {
            return Some(Err(anyhow!(
                "the other device has not confirmed the security words yet"
            )));
        };
        let peer_handle = record.handle();
        if let Err(err) = save_merged_contact(&mut guard.trust, store, record, now_unix) {
            return Some(Err(err));
        }
        if let Some(host) = guard.host_pairing.as_mut() {
            host.saved = true;
        }
        Some(Ok(PairConfirmResult {
            saved: true,
            peer_handle: Some(peer_handle),
        }))
    }

    /// Initiates a real over-QUIC `CPace` pairing exchange with `params.peer_endpoint_id` (`pair.join`).
    pub async fn join_pairing(
        &self,
        transport: &IrohTransport,
        store: &ArcStore,
        params: PairJoinParams,
        now_unix: u64,
    ) -> anyhow::Result<PairJoinResult> {
        let peer_ep = parse_endpoint_id(&params.peer_endpoint_id)
            .map_err(|e| anyhow!("invalid peerEndpointId: {e}"))?;
        if let Some(addr_str) = params.peer_addr.as_deref().filter(|s| !s.trim().is_empty()) {
            let sock: SocketAddr = addr_str
                .parse()
                .with_context(|| format!("invalid peerAddr `{addr_str}`"))?;
            transport.register_peer_addrs(peer_ep, vec![sock])?;
        }

        let started = {
            let guard = self.lock();
            PairingInitiator::start(params.code.trim(), &guard.local_record)?
        };
        let session_id = started.session_id;
        let session_hex = encode_hex(&session_id);
        let (tx, rx) = oneshot::channel();

        {
            let mut guard = self.lock();
            guard.waiters.insert(session_id, tx);
        }

        let init_msg = WireMessage::PairInit {
            session_id,
            cpace_msg: started.cpace_msg,
            device_record: started.local_record_bytes,
        };
        if let Err(err) = transport.send_wire_direct(peer_ep, init_msg).await {
            let mut guard = self.lock();
            guard.waiters.remove(&session_id);
            return Err(err.into());
        }

        let reply = match tokio::time::timeout(PAIRING_EXCHANGE_TIMEOUT, rx).await {
            Ok(Ok(msg)) => msg,
            Ok(Err(_)) => bail!("pairing waiter cancelled before peer response"),
            Err(_) => {
                let mut guard = self.lock();
                guard.waiters.remove(&session_id);
                bail!("timed out waiting for peer pairing response");
            }
        };

        let mut initiator = started.initiator;
        let verification = match reply {
            WireMessage::PairResponse {
                cpace_msg,
                device_record,
                confirm_mac,
                ..
            } => match initiator.process_response(&cpace_msg, &device_record, confirm_mac) {
                Ok(verification) => verification,
                Err(err) => {
                    let notice = WireMessage::PairReject {
                        session_id,
                        reason: "pairing code did not match".to_owned(),
                    };
                    let _ = transport.send_wire_direct(peer_ep, notice).await;
                    return Err(err.into());
                }
            },
            WireMessage::PairReject { reason, .. } => {
                bail!("peer rejected pairing: {reason}");
            }
            _ => bail!("unexpected control frame during pairing"),
        };

        let peer_handle = verification.peer_record.handle();
        let peer_fingerprint = fingerprint_hex(&verification.peer_record.identity_pub);
        let sas_words = verification.sas_words.to_vec();

        if params.auto_confirm_sas == Some(true) {
            let confirm_msg = WireMessage::PairConfirm {
                session_id,
                confirm_mac: verification.initiator_confirm_mac,
                sas_accepted: true,
            };
            transport.send_wire_direct(peer_ep, confirm_msg).await?;
            let saved_record = PairingInitiator::confirm_sas(verification, true)?;
            let mut guard = self.lock();
            save_merged_contact(&mut guard.trust, store, saved_record, now_unix)?;
            return Ok(PairJoinResult {
                session_id: session_hex,
                peer_handle,
                peer_fingerprint,
                sas_words,
                status: "paired".to_owned(),
            });
        }

        let mut guard = self.lock();
        guard.pending_initiators.insert(
            session_id,
            PendingInitiatorConfirm {
                peer_endpoint: peer_ep,
                verification,
            },
        );
        Ok(PairJoinResult {
            session_id: session_hex,
            peer_handle,
            peer_fingerprint,
            sas_words,
            status: "awaiting_sas".to_owned(),
        })
    }

    /// Confirms or aborts a pending `awaiting_sas` initiator pairing (`pair.confirm`, `G15`).
    pub async fn confirm_pairing(
        &self,
        transport: &IrohTransport,
        store: &ArcStore,
        params: PairConfirmParams,
        now_unix: u64,
    ) -> anyhow::Result<PairConfirmResult> {
        let session_id = parse_hex_16(&params.session_id)?;
        if let Some(hosted) = self.confirm_host_pairing(store, session_id, params.accept, now_unix)
        {
            return hosted;
        }
        let pending = {
            let mut guard = self.lock();
            guard
                .pending_initiators
                .remove(&session_id)
                .ok_or_else(|| anyhow!("unknown pairing session `{}`", params.session_id))?
        };

        let confirm_msg = WireMessage::PairConfirm {
            session_id,
            confirm_mac: pending.verification.initiator_confirm_mac,
            sas_accepted: params.accept,
        };
        let _ = transport
            .send_wire_direct(pending.peer_endpoint, confirm_msg)
            .await;

        if !params.accept {
            return Ok(PairConfirmResult {
                saved: false,
                peer_handle: None,
            });
        }

        let peer_record = PairingInitiator::confirm_sas(pending.verification, true)?;
        let peer_handle = peer_record.handle();
        let mut guard = self.lock();
        save_merged_contact(&mut guard.trust, store, peer_record, now_unix)?;
        Ok(PairConfirmResult {
            saved: true,
            peer_handle: Some(peer_handle),
        })
    }
}
