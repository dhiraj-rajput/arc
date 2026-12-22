//! Over-QUIC `CPace` pairing coordinator for both host (responder) and joiner (initiator).

mod host;
mod joiner;

use std::sync::Arc;
use std::time::Duration;

use arc_core::EndpointId;
use arc_identity::{DeviceRecord, MergeOutcome, TrustStore};
use arc_ipc::{PairConfirmResult, PairJoinResult};
use arc_proto::WireMessage;
use arc_storage::ArcStore;
use arc_transport_iroh::IrohTransport;
use tokio::sync::Notify;
use tracing::debug;

use super::DaemonIdentityManager;

pub(super) const PAIRING_EXCHANGE_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const PENDING_INITIATOR_TTL_SECS: u64 = 300;

pub(in crate::identity) struct PendingInitiatorConfirm {
    pub(super) peer_endpoint: EndpointId,
    pub(super) verification: arc_identity::InitiatorVerification,
    pub(super) created_at_unix: u64,
}

/// A peer that used our pairing code, until both sides have confirmed the security words.
pub(in crate::identity) struct HostPairing {
    pub(super) session_id: [u8; 16],
    pub(super) peer_endpoint: EndpointId,
    pub(super) peer_handle: String,
    pub(super) peer_fingerprint: String,
    pub(super) sas_words: Vec<String>,
    /// Set once the peer has proved it knows the code and confirmed the words.
    pub(super) verified: Option<DeviceRecord>,
    /// Set when the host confirms SAS before the joiner's `PairConfirm` arrives.
    pub(super) host_approved: bool,
    /// Set if the peer rejected or failed confirmation while the host was waiting.
    pub(super) aborted_reason: Option<String>,
    pub(super) saved: bool,
    /// Security alert generated if auto-confirm or host-first confirm merged a renamed contact or new device.
    pub(super) security_alert: Option<String>,
    /// Wakes a host `pair.confirm` call waiting for the joiner's `PairConfirm`/`PairReject`.
    pub(super) state_notify: Arc<Notify>,
}

/// Outcome of processing an incoming wire message in the pairing subsystem.
#[derive(Debug, Clone, Default)]
pub struct PairingWireOutcome {
    /// `true` if the wire frame was a pairing message and was consumed.
    pub handled: bool,
    /// `true` if hosted pairing state changed and should be announced immediately.
    pub host_changed: bool,
    /// Optional security alert (`G07` rename or `G08` new device) to dispatch via `NotificationRouter`.
    pub security_alert: Option<String>,
}

/// Result of `pair.join` along with any security alert raised during auto-confirm merge.
#[derive(Debug, Clone)]
pub struct JoinPairingOutcome {
    /// IPC result payload for `"pair.join"`.
    pub result: PairJoinResult,
    /// Optional security alert (`G07`/`G08`) when `auto_confirm_sas` merged the contact.
    pub security_alert: Option<String>,
}

/// Result of `pair.confirm` carrying the actual role (`"host"` or `"joiner"`) and any security alert.
#[derive(Debug, Clone)]
pub struct ConfirmPairingOutcome {
    /// Role of this daemon in the confirmed pairing (`"host"` or `"joiner"`).
    pub role: &'static str,
    /// IPC result payload for `"pair.confirm"`.
    pub result: PairConfirmResult,
    /// Peer identity fingerprint, when known.
    pub peer_fingerprint: Option<String>,
    /// Optional security alert (`G07`/`G08`) raised during contact merge.
    pub security_alert: Option<String>,
}

pub(super) fn merge_outcome_alert(peer_handle: &str, outcome: &MergeOutcome) -> Option<String> {
    match outcome {
        MergeOutcome::DisplayNameChanged { previous, current } => Some(format!(
            "Contact {peer_handle} changed display name from {previous} to {current}"
        )),
        MergeOutcome::NewDeviceAttached { device_name } => Some(format!(
            "Contact {peer_handle} attached a new verified device: {device_name}"
        )),
        MergeOutcome::Added | MergeOutcome::Updated => None,
    }
}

pub(super) fn save_merged_contact(
    trust: &mut TrustStore,
    store: &ArcStore,
    peer_record: DeviceRecord,
    now_unix: u64,
) -> anyhow::Result<Option<String>> {
    let identity_pub = peer_record.identity_pub;
    let peer_handle = peer_record.handle();
    let outcome = trust.merge_device_record(peer_record, now_unix)?;
    if let Some(contact) = trust.get(&identity_pub) {
        store.upsert_contact_blob(&identity_pub, &contact.to_bytes()?)?;
    }
    Ok(merge_outcome_alert(&peer_handle, &outcome))
}

impl DaemonIdentityManager {
    /// Evicts abandoned `pending_initiators` past their TTL and expires stale hosted pairing codes.
    #[must_use]
    pub fn sweep_expired_pairings(&self, now_unix: u64) -> bool {
        let mut guard = self.lock();
        guard.pending_initiators.retain(|_, pending| {
            now_unix.saturating_sub(pending.created_at_unix) < PENDING_INITIATOR_TTL_SECS
        });

        let mut host_expired = false;
        if guard.responder.is_some() && now_unix >= guard.responder_expires_at_unix {
            guard.responder = None;
            if let Some(host) = guard.host_pairing.as_mut() {
                if !host.saved && host.verified.is_none() {
                    if host.host_approved {
                        host.aborted_reason = Some("pairing code expired".to_owned());
                        host.state_notify.notify_waiters();
                    } else {
                        guard.host_pairing = None;
                    }
                    host_expired = true;
                }
            } else {
                host_expired = true;
            }
        }
        host_expired
    }

    /// Handles an incoming `arc/1` message if it is a `CPace` pairing frame.
    pub async fn handle_pairing_wire(
        &self,
        transport: &IrohTransport,
        store: &ArcStore,
        from: EndpointId,
        msg: &WireMessage,
        now_unix: u64,
    ) -> PairingWireOutcome {
        match msg {
            WireMessage::PairInit {
                session_id,
                cpace_msg,
                device_record,
            } => {
                let (response, host_changed) =
                    self.answer_pair_init(from, *session_id, cpace_msg, device_record, now_unix);
                if let Err(err) = transport.send_wire_direct(from, response).await {
                    debug!(error = %err, "failed sending PairResponse/PairReject");
                }
                PairingWireOutcome {
                    handled: true,
                    host_changed,
                    security_alert: None,
                }
            }
            WireMessage::PairConfirm {
                session_id,
                confirm_mac,
                sas_accepted,
            } => {
                let (host_changed, security_alert) = self.apply_pair_confirm(
                    store,
                    from,
                    *session_id,
                    *confirm_mac,
                    *sas_accepted,
                    now_unix,
                );
                PairingWireOutcome {
                    handled: true,
                    host_changed,
                    security_alert,
                }
            }
            WireMessage::PairResponse { session_id, .. }
            | WireMessage::PairReject { session_id, .. } => {
                let host_changed = if let WireMessage::PairReject { reason, .. } = msg {
                    self.apply_pair_reject(from, *session_id, reason)
                } else {
                    false
                };
                let waiter = {
                    let mut guard = self.lock();
                    let matches_peer = guard
                        .waiters
                        .get(session_id)
                        .is_some_and(|(expected, _)| *expected == from);
                    if matches_peer {
                        guard.waiters.remove(session_id).map(|(_, tx)| tx)
                    } else {
                        None
                    }
                };
                if let Some(tx) = waiter {
                    let _ = tx.send(msg.clone());
                }
                PairingWireOutcome {
                    handled: true,
                    host_changed,
                    security_alert: None,
                }
            }
            WireMessage::Hello { .. }
            | WireMessage::Offer(_)
            | WireMessage::OfferReply { .. }
            | WireMessage::Cancel { .. } => PairingWireOutcome::default(),
        }
    }
}
