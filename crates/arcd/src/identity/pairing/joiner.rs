//! Joiner (initiator) side of `CPace` pairing.

use std::net::SocketAddr;

use anyhow::{Context, anyhow, bail};
use arc_core::{encode_hex, parse_endpoint_id};
use arc_identity::{PairingInitiator, fingerprint_hex};
use arc_ipc::{PairConfirmParams, PairConfirmResult, PairJoinParams, PairJoinResult};
use arc_proto::WireMessage;
use arc_storage::ArcStore;
use arc_transport_iroh::IrohTransport;
use tokio::sync::oneshot;

use super::{
    ConfirmPairingOutcome, JoinPairingOutcome, PAIRING_EXCHANGE_TIMEOUT, PendingInitiatorConfirm,
    save_merged_contact,
};
use crate::identity::{DaemonIdentityManager, parse_hex_16};

impl DaemonIdentityManager {
    /// Initiates a real over-QUIC `CPace` pairing exchange with `params.peer_endpoint_id` (`pair.join`).
    pub async fn join_pairing(
        &self,
        transport: &IrohTransport,
        store: &ArcStore,
        params: PairJoinParams,
        now_unix: u64,
    ) -> anyhow::Result<JoinPairingOutcome> {
        let _ = self.sweep_expired_pairings(now_unix);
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
            guard.waiters.insert(session_id, (peer_ep, tx));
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

        if params.auto_confirm_sas == Some(true) {
            return self
                .finish_auto_confirm_join(
                    transport,
                    store,
                    peer_ep,
                    session_id,
                    session_hex,
                    verification,
                    now_unix,
                )
                .await;
        }

        let peer_handle = verification.peer_record.handle();
        let peer_fingerprint = fingerprint_hex(&verification.peer_record.identity_pub);
        let sas_words = verification.sas_words.to_vec();
        let mut guard = self.lock();
        guard.pending_initiators.insert(
            session_id,
            PendingInitiatorConfirm {
                peer_endpoint: peer_ep,
                verification,
                created_at_unix: now_unix,
            },
        );
        Ok(JoinPairingOutcome {
            result: PairJoinResult {
                session_id: session_hex,
                peer_handle,
                peer_fingerprint,
                sas_words,
                status: "awaiting_sas".to_owned(),
            },
            security_alert: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_auto_confirm_join(
        &self,
        transport: &IrohTransport,
        store: &ArcStore,
        peer_ep: [u8; 32],
        session_id: [u8; 16],
        session_hex: String,
        verification: arc_identity::InitiatorVerification,
        now_unix: u64,
    ) -> anyhow::Result<JoinPairingOutcome> {
        let peer_handle = verification.peer_record.handle();
        let peer_fingerprint = fingerprint_hex(&verification.peer_record.identity_pub);
        let sas_words = verification.sas_words.to_vec();
        let confirm_msg = WireMessage::PairConfirm {
            session_id,
            confirm_mac: verification.initiator_confirm_mac,
            sas_accepted: true,
        };
        transport.send_wire_direct(peer_ep, confirm_msg).await?;
        let saved_record = PairingInitiator::confirm_sas(verification, true)?;
        let security_alert = {
            let mut guard = self.lock();
            save_merged_contact(&mut guard.trust, store, saved_record, now_unix)?
        };
        Ok(JoinPairingOutcome {
            result: PairJoinResult {
                session_id: session_hex,
                peer_handle,
                peer_fingerprint,
                sas_words,
                status: "paired".to_owned(),
            },
            security_alert,
        })
    }

    /// Confirms or aborts a pending `awaiting_sas` pairing for either host or joiner (`pair.confirm`, `G15`).
    pub async fn confirm_pairing(
        &self,
        transport: &IrohTransport,
        store: &ArcStore,
        params: PairConfirmParams,
        now_unix: u64,
    ) -> anyhow::Result<ConfirmPairingOutcome> {
        let _ = self.sweep_expired_pairings(now_unix);
        let session_id = parse_hex_16(&params.session_id)?;
        if let Some(hosted) = self
            .confirm_host_pairing(transport, store, session_id, params.accept, now_unix)
            .await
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

        let peer_fingerprint = fingerprint_hex(&pending.verification.peer_record.identity_pub);
        let confirm_msg = WireMessage::PairConfirm {
            session_id,
            confirm_mac: pending.verification.initiator_confirm_mac,
            sas_accepted: params.accept,
        };
        let _ = transport
            .send_wire_direct(pending.peer_endpoint, confirm_msg)
            .await;

        if !params.accept {
            return Ok(ConfirmPairingOutcome {
                role: "joiner",
                result: PairConfirmResult {
                    saved: false,
                    peer_handle: None,
                },
                peer_fingerprint: Some(peer_fingerprint),
                security_alert: None,
            });
        }

        let peer_record = PairingInitiator::confirm_sas(pending.verification, true)?;
        let peer_handle = peer_record.handle();
        let security_alert = {
            let mut guard = self.lock();
            save_merged_contact(&mut guard.trust, store, peer_record, now_unix)?
        };
        Ok(ConfirmPairingOutcome {
            role: "joiner",
            result: PairConfirmResult {
                saved: true,
                peer_handle: Some(peer_handle),
            },
            peer_fingerprint: Some(peer_fingerprint),
            security_alert,
        })
    }
}
