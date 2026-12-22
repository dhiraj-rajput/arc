//! Daemon identity keys, signed device record, persistent `TrustStore`,
//! over-QUIC `CPace` pairing coordinator, policy context, and persistent outbox (`Phase 4`).

mod contacts;
mod keys;
mod offer_policy;
mod outbox;
mod pairing;

use anyhow::Context;
use arc_core::{EndpointId, OutboxQueue, PolicyConfig, UnknownRateLimiter};
use arc_identity::{DeviceKeypair, DeviceRecord, IdentityKeypair, PairingResponder, TrustStore};
use arc_proto::WireMessage;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

pub use contacts::ResolvedTarget;
pub use pairing::{ConfirmPairingOutcome, JoinPairingOutcome, PairingWireOutcome};
use pairing::{HostPairing, PendingInitiatorConfirm};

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
    responder_expires_at_unix: u64,
    host_pairing: Option<HostPairing>,
    host_auto_confirm: bool,
    pending_initiators: HashMap<[u8; 16], PendingInitiatorConfirm>,
    waiters: HashMap<[u8; 16], (EndpointId, oneshot::Sender<WireMessage>)>,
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
    fn lock(&self) -> std::sync::MutexGuard<'_, IdentityInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Decodes a 32-character hex offer/session ID into `[u8; 16]`.
pub fn parse_hex_16(hex: &str) -> anyhow::Result<[u8; 16]> {
    arc_core::decode_hex(hex.trim()).context("expected 32 hex chars")
}
