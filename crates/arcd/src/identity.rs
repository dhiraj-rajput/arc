//! Daemon identity keys, signed device record, persistent `TrustStore`,
//! over-QUIC `CPace` pairing coordinator, policy context, and persistent outbox (`Phase 4`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use arc_core::{
    AutoAcceptRule, Clock, CoreError, EndpointId, OfferId, OutboxItem, OutboxQueue,
    PeerTrustSnapshot, PolicyConfig, PolicyDecision, PolicyEvalInput, SystemClock,
    UnknownRateLimiter, encode_hex, evaluate_offer_policy, parse_endpoint_id,
};
use arc_identity::{
    ContactRecord, DeviceKeypair, DeviceRecord, IdentityKeypair, KeyStorage, PairingCode,
    PairingInitiator, PairingResponder, RevocationSet, TrustMode, TrustStore, fingerprint_hex,
    open_key_storage, render_pairing_uri,
};
use arc_ipc::{
    ContactRevokeParams, ContactRevokeResult, ContactSummary, ContactTrustParams,
    ContactsListResult, OfferItem, PairConfirmParams, PairConfirmResult, PairJoinParams,
    PairJoinResult, PairStartResult, PairStatusResult, WhoamiResult,
};
use arc_proto::{OfferSummary, WireMessage};
use arc_safety::sanitize_display;
use arc_storage::ArcStore;
use arc_transport_iroh::IrohTransport;
use tokio::sync::oneshot;
use tracing::{debug, info, warn};

const PAIRING_EXCHANGE_TIMEOUT: Duration = Duration::from_secs(15);

struct PendingInitiatorConfirm {
    peer_endpoint: EndpointId,
    verification: arc_identity::InitiatorVerification,
}

/// A peer that used our pairing code, until the local user has compared the security words.
struct HostPairing {
    session_id: [u8; 16],
    peer_handle: String,
    peer_fingerprint: String,
    sas_words: Vec<String>,
    /// Set once the peer has proved it knows the code and confirmed the words.
    verified: Option<DeviceRecord>,
    saved: bool,
}

struct IdentityInner {
    identity: IdentityKeypair,
    device: DeviceKeypair,
    local_record: DeviceRecord,
    display_name: String,
    device_name: String,
    trust: TrustStore,
    policy_config: PolicyConfig,
    unknown_limiter: UnknownRateLimiter,
    outbox: OutboxQueue,
    responder: Option<PairingResponder>,
    host_pairing: Option<HostPairing>,
    host_auto_confirm: bool,
    pending_initiators: HashMap<[u8; 16], PendingInitiatorConfirm>,
    waiters: HashMap<[u8; 16], oneshot::Sender<WireMessage>>,
}

/// Thread-safe daemon identity, trust, pairing, and outbox manager.
#[derive(Clone)]
pub struct DaemonIdentityManager {
    inner: Arc<Mutex<IdentityInner>>,
}

impl std::fmt::Debug for DaemonIdentityManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonIdentityManager")
            .finish_non_exhaustive()
    }
}

impl DaemonIdentityManager {
    /// Initializes persistent identity + device keys, loads contacts/revocations/outbox from `ArcStore`.
    pub fn load_or_init(data_dir: &Path, store: &ArcStore) -> anyhow::Result<Self> {
        let passphrase = std::env::var("ARC_KEY_PASSPHRASE")
            .ok()
            .filter(|s| !s.is_empty());
        let insecure_dev_key = std::env::var("ARC_INSECURE_DEV_KEY").as_deref() == Ok("1");
        let keystore = open_key_storage(data_dir, passphrase.as_deref(), true, insecure_dev_key)
            .context("failed to unlock Arc identity key storage")?;

        let now_unix = SystemClock.now_unix();
        let display_name = std::env::var("ARC_DISPLAY_NAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("USER").ok().filter(|s| !s.trim().is_empty()))
            .or_else(|| {
                std::env::var("USERNAME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "arc".to_owned());
        let device_name = std::env::var("HOSTNAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("COMPUTERNAME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "device".to_owned());

        let identity = if let Some(existing) = keystore.load_identity()? {
            existing
        } else {
            let fresh = IdentityKeypair::generate()?;
            keystore.save_identity(&fresh)?;
            fresh
        };

        let device = if let Some(existing) = keystore.load_device()? {
            existing
        } else {
            let fresh = DeviceKeypair::generate()?;
            keystore.save_device(&fresh)?;
            fresh
        };

        let local_record =
            identity.sign_device(device.public_bytes(), &display_name, &device_name, now_unix);

        let mut contacts = Vec::new();
        for (_k, blob) in store.list_contact_blobs()? {
            match ContactRecord::from_bytes(&blob) {
                Ok(rec) => contacts.push(rec),
                Err(err) => warn!(error = %err, "ignoring corrupt contact blob in ArcStore"),
            }
        }

        let mut revocations = RevocationSet::default();
        for id_key in store.list_revoked_identities()? {
            revocations.revoke_identity(id_key);
        }
        for dev_key in store.list_revoked_devices()? {
            revocations.revoke_device(dev_key);
        }

        let trust = TrustStore::from_parts(contacts, revocations);
        let outbox = OutboxQueue::load_from_store(store, now_unix)?;

        info!(
            handle = %local_record.handle(),
            contacts = trust.contacts().count(),
            outbox_queued = outbox.len(),
            "initialized daemon identity"
        );

        Ok(Self {
            inner: Arc::new(Mutex::new(IdentityInner {
                identity,
                device,
                local_record,
                display_name: sanitize_display(&display_name, 32),
                device_name: sanitize_display(&device_name, 32),
                trust,
                policy_config: PolicyConfig::default(),
                unknown_limiter: UnknownRateLimiter::default(),
                outbox,
                responder: None,
                host_pairing: None,
                host_auto_confirm: false,
                pending_initiators: HashMap::new(),
                waiters: HashMap::new(),
            })),
        })
    }

    /// Returns the 32-byte Ed25519 secret key matching [`Self::device_public_bytes`] so `IrohTransport`
    /// advertises the exact signed device key as its QUIC endpoint identity.
    #[must_use]
    pub fn device_secret_bytes(&self) -> [u8; 32] {
        let guard = self.lock();
        *guard.device.secret_bytes()
    }

    /// Returns the public identity summary for `"identity.whoami"`.
    #[must_use]
    pub fn whoami(&self, endpoint_id_hex: &str, listen_addrs: Vec<String>) -> WhoamiResult {
        let guard = self.lock();
        let id_pub = guard.identity.public_bytes();
        WhoamiResult {
            identity_fingerprint: fingerprint_hex(&id_pub),
            short_tag: guard.identity.short_tag(),
            handle: guard.local_record.handle(),
            display_name: guard.display_name.clone(),
            device_name: guard.device_name.clone(),
            endpoint_id: endpoint_id_hex.to_owned(),
            listen_addrs,
            contact_count: u64::try_from(guard.trust.contacts().count()).unwrap_or(u64::MAX),
        }
    }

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

    /// Lists all active paired contacts (`contacts.list`).
    #[must_use]
    pub fn list_contacts(&self) -> ContactsListResult {
        let guard = self.lock();
        let contacts = guard
            .trust
            .contacts()
            .map(|c| ContactSummary {
                handle: c.handle(),
                fingerprint: c.fingerprint(),
                display_name: c.display_name.clone(),
                previous_display_names: c.previous_display_names.clone(),
                trust_mode: c.trust.label().to_owned(),
                fully_trusted: c.fully_trusted,
                device_count: u64::try_from(c.devices.len()).unwrap_or(u64::MAX),
                device_endpoints: c
                    .devices
                    .iter()
                    .map(|d| encode_hex(&d.device_pub))
                    .collect(),
            })
            .collect();
        ContactsListResult { contacts }
    }

    /// Returns `true` if `endpoint` is a device of a paired contact that is not blocked or revoked.
    #[must_use]
    pub fn is_trusted_contact(&self, endpoint: &EndpointId) -> bool {
        let guard = self.lock();
        guard.trust.contacts().any(|c| {
            !matches!(c.trust, TrustMode::Block)
                && c.devices.iter().any(|d| d.device_pub == *endpoint)
                && !guard
                    .trust
                    .revocations()
                    .is_device_or_owner_revoked(&c.identity_pub, endpoint)
        })
    }

    /// Resolves `send --to <target>` either as a paired contact (`@handle` / fingerprint) or raw 64-hex `EndpointId`.
    pub fn resolve_send_target(&self, raw_target: &str) -> anyhow::Result<ResolvedTarget> {
        let guard = self.lock();
        if let Ok(contact) = guard.trust.resolve_target(raw_target) {
            let endpoints: Vec<EndpointId> = contact
                .devices
                .iter()
                .filter(|d| {
                    !guard
                        .trust
                        .revocations()
                        .is_device_or_owner_revoked(&contact.identity_pub, &d.device_pub)
                })
                .map(|d| d.device_pub)
                .collect();
            if endpoints.is_empty() {
                bail!("contact `{}` has no active devices", contact.handle());
            }
            return Ok(ResolvedTarget {
                identity_pub: Some(contact.identity_pub),
                endpoints,
            });
        }
        if let Ok(ep) = parse_endpoint_id(raw_target) {
            if guard.trust.revocations().revoked_devices.contains(&ep)
                || guard.trust.revocations().revoked_identities.contains(&ep)
            {
                bail!("target peer/device is revoked");
            }
            return Ok(ResolvedTarget {
                identity_pub: None,
                endpoints: vec![ep],
            });
        }
        Err(anyhow!("unknown peer or contact `{raw_target}`"))
    }

    /// Evaluates inbound offer policy for `(peer, summary)` against `TrustStore` + rate limits (§6.4).
    #[must_use]
    pub fn evaluate_inbound_offer(
        &self,
        peer: EndpointId,
        summary: &OfferSummary,
        pending_total: usize,
        pending_from_peer: usize,
        available_dest_bytes: u64,
        now_unix: u64,
    ) -> (PolicyDecision, String, bool) {
        let mut guard = self.lock();
        if guard.trust.revocations().revoked_devices.contains(&peer) {
            return (PolicyDecision::DropSilent, encode_hex(&peer[..8]), false);
        }

        let (snapshot, label, fully_trusted) =
            if let Some(contact) = guard.trust.find_by_device(&peer) {
                let auto_accept = match &contact.trust {
                    TrustMode::AutoAccept {
                        max_bytes,
                        allowed_extensions,
                        dest_dir,
                    } => Some(AutoAcceptRule {
                        max_bytes: *max_bytes,
                        allowed_extensions: allowed_extensions.clone(),
                        dest_dir: dest_dir.clone(),
                    }),
                    _ => None,
                };
                let snap = PeerTrustSnapshot {
                    is_known: true,
                    is_blocked_or_revoked: matches!(contact.trust, TrustMode::Block),
                    fully_trusted: contact.fully_trusted,
                    auto_accept,
                };
                (snap, contact.handle(), contact.fully_trusted)
            } else {
                (PeerTrustSnapshot::default(), encode_hex(&peer[..8]), false)
            };

        let hour_utc = u8::try_from((now_unix / 3600) % 24).unwrap_or(0);
        let cfg = guard.policy_config.clone();
        let decision = evaluate_offer_policy(
            &PolicyEvalInput {
                peer,
                summary,
                trust: &snapshot,
                pending_total,
                pending_from_peer,
                available_dest_bytes,
                hour_utc,
                config: &cfg,
                now_unix,
            },
            &mut guard.unknown_limiter,
        );
        (decision, label, fully_trusted)
    }

    /// Returns sender label and `fully_trusted` status for a known device endpoint.
    #[must_use]
    pub fn peer_quarantine_meta(&self, peer: &EndpointId) -> (String, bool) {
        let guard = self.lock();
        match guard.trust.find_by_device(peer) {
            Some(c) => (c.handle(), c.fully_trusted),
            None => (encode_hex(&peer[..8]), false),
        }
    }

    /// Formats a tracked [`arc_core::OfferRecord`] into IPC [`OfferItem`].
    #[must_use]
    pub fn format_offer_item(&self, rec: &arc_core::OfferRecord) -> OfferItem {
        let (from_label, _) = self.peer_quarantine_meta(&rec.peer);
        OfferItem {
            offer_id: encode_hex(&rec.summary.offer_id),
            from_label,
            from_endpoint: encode_hex(&rec.peer),
            file_count: rec.summary.file_count,
            total_bytes: rec.summary.total_bytes,
            top_names: rec.summary.top_names.clone(),
            note: rec.summary.note.clone(),
            state: rec.state.label().to_owned(),
            expires_at_unix: rec.summary.expires_at_unix,
        }
    }

    /// Updates trust policy for a paired contact (`contacts.trust`).
    pub fn update_contact_trust(
        &self,
        store: &ArcStore,
        params: &ContactTrustParams,
        now_unix: u64,
    ) -> anyhow::Result<ContactSummary> {
        let mut guard = self.lock();
        let identity_pub = guard.trust.resolve_target(&params.target)?.identity_pub;
        let trust = match params.mode.as_str() {
            "ask" => TrustMode::Ask,
            "block" => TrustMode::Block,
            "auto-accept" => TrustMode::AutoAccept {
                max_bytes: params
                    .max_bytes
                    .unwrap_or(arc_identity::DEFAULT_AUTO_ACCEPT_MAX_BYTES),
                allowed_extensions: params.allowed_extensions.clone().unwrap_or_default(),
                dest_dir: params.dest_dir.clone(),
            },
            other => bail!("invalid trust mode `{other}` (expected ask|auto-accept|block)"),
        };
        let updated =
            guard
                .trust
                .set_trust(&identity_pub, trust, params.fully_trusted, now_unix)?;
        store.upsert_contact_blob(&updated.identity_pub, &updated.to_bytes()?)?;
        Ok(ContactSummary {
            handle: updated.handle(),
            fingerprint: updated.fingerprint(),
            display_name: updated.display_name.clone(),
            previous_display_names: updated.previous_display_names.clone(),
            trust_mode: updated.trust.label().to_owned(),
            fully_trusted: updated.fully_trusted,
            device_count: u64::try_from(updated.devices.len()).unwrap_or(u64::MAX),
            device_endpoints: updated
                .devices
                .iter()
                .map(|d| encode_hex(&d.device_pub))
                .collect(),
        })
    }

    /// Revokes either a single lost device (`G14`) or an entire contact identity (`G10`, `F05`).
    pub fn revoke_contact(
        &self,
        store: &ArcStore,
        params: &ContactRevokeParams,
        now_unix: u64,
    ) -> anyhow::Result<(ContactRevokeResult, Vec<EndpointId>)> {
        let mut guard = self.lock();
        let identity_pub = guard.trust.resolve_target(&params.target)?.identity_pub;

        if let Some(dev_hex) = params.device_pub.as_deref() {
            let dev_pub =
                parse_endpoint_id(dev_hex).map_err(|e| anyhow!("invalid devicePub: {e}"))?;
            let removed = guard
                .trust
                .revoke_device(&identity_pub, dev_pub, now_unix)?;
            store.add_revoked_device(&dev_pub)?;
            if let Some(contact) = guard.trust.get(&identity_pub) {
                store.upsert_contact_blob(&identity_pub, &contact.to_bytes()?)?;
            }
            return Ok((
                ContactRevokeResult {
                    revoked: removed,
                    aborted_transfers: 0,
                },
                if removed { vec![dev_pub] } else { Vec::new() },
            ));
        }

        let removed = guard.trust.revoke_identity(identity_pub);
        store.add_revoked_identity(&identity_pub)?;
        let _ = store.remove_contact_blob(&identity_pub)?;
        let _ = guard
            .outbox
            .cancel_for_identity(&identity_pub, Some(store))?;

        let mut purged_endpoints = Vec::new();
        if let Some(c) = removed {
            for d in &c.devices {
                store.add_revoked_device(&d.device_pub)?;
                purged_endpoints.push(d.device_pub);
            }
        }
        Ok((
            ContactRevokeResult {
                revoked: !purged_endpoints.is_empty(),
                aborted_transfers: 0,
            },
            purged_endpoints,
        ))
    }

    /// Enqueues an undelivered offer for offline contact retry (`H01`).
    pub fn enqueue_outbox(&self, store: &ArcStore, item: OutboxItem) -> Result<(), CoreError> {
        let mut guard = self.lock();
        guard.outbox.enqueue(item, Some(store))
    }

    /// Drains due outbox entries for retry processing.
    #[must_use]
    pub fn due_outbox_items(&self, now_unix: u64) -> Vec<OutboxItem> {
        let guard = self.lock();
        guard.outbox.due_items(now_unix)
    }

    /// Drops a saved retry. Returns `true` if one existed.
    #[must_use]
    pub fn cancel_outbox(&self, store: &ArcStore, offer_id: &OfferId) -> bool {
        let mut guard = self.lock();
        guard.outbox.remove(offer_id, Some(store)).unwrap_or(false)
    }

    /// Marks an outbox item as delivered (`H01`).
    pub fn mark_outbox_delivered(&self, store: &ArcStore, offer_id: &OfferId) {
        let mut guard = self.lock();
        let _ = guard.outbox.remove(offer_id, Some(store));
    }

    /// Advances exponential backoff after failed retry (`H01`).
    pub fn mark_outbox_retry_failed(&self, store: &ArcStore, offer_id: &OfferId, now_unix: u64) {
        let mut guard = self.lock();
        let _ = guard
            .outbox
            .record_retry_failure(offer_id, now_unix, Some(store));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, IdentityInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Target endpoints resolved from `@handle`, fingerprint, or raw 64-hex ID.
#[derive(Debug, Clone)]
pub struct ResolvedTarget {
    /// Owning identity public key when target matched a paired contact.
    pub identity_pub: Option<[u8; 32]>,
    /// Candidate destination device endpoint IDs.
    pub endpoints: Vec<EndpointId>,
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

/// Decodes a 32-character hex offer/session ID into `[u8; 16]`.
pub fn parse_hex_16(hex: &str) -> anyhow::Result<[u8; 16]> {
    let trimmed = hex.trim();
    if trimmed.len() != 32 {
        bail!("expected 32 hex chars, got {}", trimmed.len());
    }
    let mut out = [0u8; 16];
    for (idx, chunk) in trimmed.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let chunk_str = std::str::from_utf8(chunk)?;
        out[idx] = u8::from_str_radix(chunk_str, 16)?;
    }
    Ok(out)
}
