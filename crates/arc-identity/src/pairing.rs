//! `CPace` balanced PAKE pairing, 4-word SAS comparison, key confirmation, and rate limits (`G01`–`G05`, `G15`).

use std::fmt;

use pakery_cpace::{CpaceInitiator, CpaceMode, CpaceOutput, CpaceResponder, InitiatorState};
use pakery_crypto::suites::CpaceRistretto255;
use rand::rngs::SysRng;
use rand_core::UnwrapErr;
use subtle::ConstantTimeEq as _;
use zeroize::Zeroize as _;

use crate::error::IdentityError;
use crate::keys::{DeviceRecord, fill_random_bytes};

/// Default lifetime of a one-time pairing code (5 minutes, §4.2).
pub const PAIRING_TTL_SECS: u64 = 300;

/// Maximum failed verification attempts before a pairing code is permanently burned (§4.2, `G01`).
pub const MAX_PAIRING_ATTEMPTS: u8 = 5;

const CHANNEL_ID: &[u8] = b"arc/pair/v1";
const CONFIRM_DOMAIN_INIT: &[u8] = b"arc/pair/confirm-initiator/v1";
const CONFIRM_DOMAIN_RESP: &[u8] = b"arc/pair/confirm-responder/v1";
const SAS_DOMAIN: &[u8] = b"arc/pair/sas/v1";

/// PGp-inspired 256-word clear spoken dictionary for 4-word SAS comparison (§4.2).
const SAS_WORDS: [&str; 256] = [
    "acorn", "amber", "anchor", "apple", "apron", "arctic", "arrow", "atlas", "august", "autumn",
    "badge", "bamboo", "banjo", "barley", "barrel", "basil", "basket", "beacon", "beaver", "bison",
    "blazer", "bloom", "boulder", "breeze", "bridge", "bronze", "brook", "bucket", "cactus",
    "camel", "candle", "canyon", "carbon", "carpet", "carrot", "castle", "cedar", "celery",
    "chalk", "cherry", "chisel", "cider", "circle", "citrus", "clamor", "clever", "cliff", "clock",
    "clover", "cobble", "cocoa", "comet", "compass", "copper", "coral", "cotton", "crater",
    "creek", "cricket", "crown", "crystal", "daisy", "dancer", "delta", "desert", "diamond",
    "dolphin", "donkey", "dragon", "driver", "eagle", "ember", "emerald", "engine", "falcon",
    "feather", "fender", "fern", "fiddle", "filter", "finches", "fjord", "flame", "flannel",
    "flicker", "flint", "flower", "forest", "fossil", "foxglove", "frame", "frost", "galaxy",
    "garden", "garlic", "gazelle", "gecko", "ginger", "glacier", "glider", "globe", "gopher",
    "granite", "grape", "gravel", "griffin", "groove", "guitar", "hammer", "harbor", "harvest",
    "hazel", "helmet", "heron", "hickory", "hollow", "honey", "horizon", "hornet", "hunter",
    "igloo", "indigo", "insect", "island", "ivory", "jacket", "jaguar", "jasper", "javelin",
    "jelly", "juniper", "kayak", "kettle", "kestrel", "kitchen", "kitten", "knuckle", "koala",
    "ladder", "lagoon", "lantern", "larch", "laurel", "ledger", "lemon", "leopard", "lichen",
    "lilac", "linden", "lizard", "lobster", "locket", "locust", "lotus", "lumber", "magnet",
    "magpie", "mango", "mantis", "maple", "marble", "marmot", "meadow", "melon", "meteor",
    "mineral", "minnow", "mirror", "mitten", "monkey", "monsoon", "mortar", "mosaic", "mossy",
    "muffin", "mulberry", "mustard", "narwhal", "nectar", "needle", "nettle", "nickel", "nimbus",
    "noodle", "nutmeg", "oasis", "obsidian", "ocelot", "octave", "octopus", "olive", "onion",
    "opal", "orange", "orchard", "orchid", "oriole", "osprey", "otter", "outlet", "oyster",
    "paddle", "panda", "panther", "papaya", "parade", "parcel", "parrot", "parsley", "pebble",
    "pelican", "pencil", "pepper", "falconet", "picnic", "pigeon", "pillar", "pinecone", "pioneer",
    "pirate", "planet", "plover", "plumage", "pocket", "pollen", "poncho", "poplar", "porch",
    "portal", "possum", "potato", "prairie", "pretzel", "puffin", "pulley", "pumpkin", "pyramid",
    "python", "quail", "quartz", "quiver", "rabbit", "raccoon", "radish", "rafter", "rainbow",
    "raisin", "raptor", "raven", "redwood", "ripple", "river", "robin", "rocket", "rooster",
    "rosebud",
];

/// Abstract balanced-PAKE provider trait (ADR 0004).
pub trait PakeProvider {
    /// Initiator ephemeral state carried between step 1 and step 2.
    type InitiatorState;

    /// Initiates a balanced PAKE exchange, returning `(wire_share_a, state)`.
    fn start(
        secret: &[u8],
        sid: &[u8],
        ad_a: &[u8],
    ) -> Result<(Vec<u8>, Self::InitiatorState), IdentityError>;

    /// Responds to `wire_share_a`, returning `(wire_share_b, shared_key)`.
    fn respond(
        wire_share_a: &[u8],
        secret: &[u8],
        sid: &[u8],
        ad_a: &[u8],
        ad_b: &[u8],
    ) -> Result<(Vec<u8>, [u8; 32]), IdentityError>;

    /// Completes the initiator side using `wire_share_b`, returning `shared_key`.
    fn finish(
        state: Self::InitiatorState,
        wire_share_b: &[u8],
        ad_b: &[u8],
    ) -> Result<[u8; 32], IdentityError>;
}

/// Production CPace-Ristretto255 balanced PAKE provider backed by `pakery-cpace`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CpaceRistrettoProvider;

impl PakeProvider for CpaceRistrettoProvider {
    type InitiatorState = InitiatorState<CpaceRistretto255>;

    fn start(
        secret: &[u8],
        sid: &[u8],
        ad_a: &[u8],
    ) -> Result<(Vec<u8>, Self::InitiatorState), IdentityError> {
        let mut rng = UnwrapErr(SysRng);
        CpaceInitiator::<CpaceRistretto255>::start(secret, CHANNEL_ID, sid, ad_a, &mut rng)
            .map_err(|e| IdentityError::Crypto(format!("CPace start failed: {e}")))
    }

    fn respond(
        wire_share_a: &[u8],
        secret: &[u8],
        sid: &[u8],
        ad_a: &[u8],
        ad_b: &[u8],
    ) -> Result<(Vec<u8>, [u8; 32]), IdentityError> {
        let mut rng = UnwrapErr(SysRng);
        let (yb, output) = CpaceResponder::<CpaceRistretto255>::respond(
            wire_share_a,
            secret,
            CHANNEL_ID,
            sid,
            ad_a,
            ad_b,
            CpaceMode::Symmetric,
            &mut rng,
        )
        .map_err(|e| IdentityError::Crypto(format!("CPace respond failed: {e}")))?;
        let key = output_key(&output)?;
        Ok((yb, key))
    }

    fn finish(
        state: Self::InitiatorState,
        wire_share_b: &[u8],
        ad_b: &[u8],
    ) -> Result<[u8; 32], IdentityError> {
        let output = state
            .finish(wire_share_b, ad_b, CpaceMode::Symmetric)
            .map_err(|e| IdentityError::Crypto(format!("CPace finish failed: {e}")))?;
        output_key(&output)
    }
}

fn output_key(output: &CpaceOutput) -> Result<[u8; 32], IdentityError> {
    let raw = output.isk.as_bytes();
    if raw.len() < 32 {
        return Err(IdentityError::Crypto("CPace ISK too short".to_owned()));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&raw[..32]);
    Ok(key)
}

/// One-time numeric/string pairing secret with a 5-minute TTL.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingCode {
    code: String,
    /// Creation timestamp (Unix seconds).
    pub created_at_unix: u64,
    /// Expiration timestamp (Unix seconds).
    pub expires_at_unix: u64,
}

impl fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingCode")
            .field("code", &"[REDACTED]")
            .field("created_at_unix", &self.created_at_unix)
            .field("expires_at_unix", &self.expires_at_unix)
            .finish()
    }
}

impl Drop for PairingCode {
    fn drop(&mut self) {
        self.code.zeroize();
    }
}

impl PairingCode {
    /// Generates a cryptographically random 6-digit pairing code (`100000`..=`999999`) valid for [`PAIRING_TTL_SECS`].
    pub fn generate(now_unix: u64) -> Result<Self, IdentityError> {
        let mut raw = [0u8; 4];
        fill_random_bytes(&mut raw)?;
        let val = u32::from_le_bytes(raw) % 900_000;
        let code = format!("{:06}", 100_000_u32.saturating_add(val));
        Ok(Self {
            code,
            created_at_unix: now_unix,
            expires_at_unix: now_unix.saturating_add(PAIRING_TTL_SECS),
        })
    }

    /// Wraps an explicit caller-supplied pairing code (useful for tests or manual codes).
    #[must_use]
    pub fn from_raw(code: impl Into<String>, now_unix: u64) -> Self {
        Self {
            code: code.into(),
            created_at_unix: now_unix,
            expires_at_unix: now_unix.saturating_add(PAIRING_TTL_SECS),
        }
    }

    /// Returns the secret code string for local display / QR rendering.
    #[must_use]
    pub fn expose_code(&self) -> &str {
        &self.code
    }
}

/// How long an unconfirmed pairing session blocks other attempts.
pub const PAIRING_SESSION_TIMEOUT_SECS: u64 = 120;

/// Output produced by [`PairingResponder::accept_init`] awaiting final confirmation.
#[derive(Debug, Clone)]
pub struct ResponderStepResult {
    /// `CPace` responder public share (`Yb`).
    pub responder_cpace_msg: Vec<u8>,
    /// BLAKE3 confirmation MAC proved by the responder.
    pub responder_confirm_mac: [u8; 32],
    /// Verified peer [`DeviceRecord`] from initiator.
    pub peer_record: DeviceRecord,
    /// Four spoken SAS words matching the initiator's view (`G15`).
    pub sas_words: [String; 4],
}

/// Pending `CPace` responder waiting for one peer to pair using a one-time [`PairingCode`].
pub struct PairingResponder {
    code: PairingCode,
    local_record: DeviceRecord,
    attempts: u8,
    consumed: bool,
    burned: bool,
    active_session: Option<PendingResponderConfirm>,
}

struct PendingResponderConfirm {
    started_at_unix: u64,
    session_id: [u8; 16],
    initiator_confirm_mac: [u8; 32],
    peer_record: DeviceRecord,
    shared_key: [u8; 32],
}

impl Drop for PendingResponderConfirm {
    fn drop(&mut self) {
        self.shared_key.zeroize();
    }
}

impl fmt::Debug for PairingResponder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingResponder")
            .field("attempts", &self.attempts)
            .field("consumed", &self.consumed)
            .field("burned", &self.burned)
            .field("has_active_session", &self.active_session.is_some())
            .finish_non_exhaustive()
    }
}

impl PairingResponder {
    /// Creates a new pairing responder holding a fresh one-time `code` and signed `local_record`.
    pub fn new(code: PairingCode, local_record: DeviceRecord) -> Result<Self, IdentityError> {
        local_record.verify()?;
        Ok(Self {
            code,
            local_record,
            attempts: 0,
            consumed: false,
            burned: false,
            active_session: None,
        })
    }

    /// Returns remaining verification attempts before burning the code.
    #[must_use]
    pub const fn remaining_attempts(&self) -> u8 {
        MAX_PAIRING_ATTEMPTS.saturating_sub(self.attempts)
    }

    /// Returns the local signed [`DeviceRecord`].
    #[must_use]
    pub const fn local_record(&self) -> &DeviceRecord {
        &self.local_record
    }

    /// Handles `PairInit`, deriving the `CPace` shared key and responder confirmation MAC (`G01`–`G05`, `G09`).
    pub fn accept_init(
        &mut self,
        session_id: [u8; 16],
        initiator_cpace_msg: &[u8],
        peer_record_bytes: &[u8],
        now_unix: u64,
    ) -> Result<ResponderStepResult, IdentityError> {
        self.ensure_available(now_unix)?;
        if let Some(active) = &self.active_session {
            if now_unix
                < active
                    .started_at_unix
                    .saturating_add(PAIRING_SESSION_TIMEOUT_SECS)
            {
                return Err(IdentityError::PairingBusy);
            }
            self.active_session = None;
        }
        if self.attempts >= MAX_PAIRING_ATTEMPTS {
            self.burned = true;
            return Err(IdentityError::PairingBurned {
                attempts: self.attempts,
            });
        }
        // Every `PairInit` is one guess at the code, whether or not the peer ever confirms.
        self.attempts = self.attempts.saturating_add(1);

        let peer_record = DeviceRecord::from_verified_bytes(peer_record_bytes)?;
        let local_bytes = self.local_record.to_bytes()?;

        let (yb, mut key) = CpaceRistrettoProvider::respond(
            initiator_cpace_msg,
            self.code.expose_code().as_bytes(),
            &session_id,
            peer_record_bytes,
            &local_bytes,
        )?;

        let responder_confirm_mac = compute_confirm_mac(
            CONFIRM_DOMAIN_RESP,
            &key,
            &session_id,
            peer_record_bytes,
            &local_bytes,
        );
        let expected_init_mac = compute_confirm_mac(
            CONFIRM_DOMAIN_INIT,
            &key,
            &session_id,
            peer_record_bytes,
            &local_bytes,
        );
        let sas_words = derive_sas_words(&key, &session_id);

        self.active_session = Some(PendingResponderConfirm {
            started_at_unix: now_unix,
            session_id,
            initiator_confirm_mac: expected_init_mac,
            peer_record: peer_record.clone(),
            shared_key: key,
        });
        key.zeroize();

        Ok(ResponderStepResult {
            responder_cpace_msg: yb,
            responder_confirm_mac,
            peer_record,
            sas_words,
        })
    }

    /// Drops the session `session_id` after the initiator gave up on it, so another attempt
    /// can start. The attempt stays counted.
    pub fn abandon(&mut self, session_id: [u8; 16]) {
        if self
            .active_session
            .as_ref()
            .is_some_and(|active| active.session_id == session_id)
        {
            self.active_session = None;
        }
    }

    /// Verifies the initiator's confirmation MAC and optional SAS acceptance (`G01`–`G05`, `G15`).
    pub fn finish_confirm(
        &mut self,
        session_id: [u8; 16],
        initiator_confirm_mac: [u8; 32],
        sas_accepted: bool,
        now_unix: u64,
    ) -> Result<DeviceRecord, IdentityError> {
        self.ensure_available(now_unix)?;

        let Some(active) = self.active_session.take() else {
            return Err(IdentityError::PairingAuthFailed);
        };
        if active.session_id != session_id {
            self.active_session = Some(active);
            return Err(IdentityError::PairingBusy);
        }

        if !bool::from(initiator_confirm_mac.ct_eq(&active.initiator_confirm_mac)) {
            if self.attempts >= MAX_PAIRING_ATTEMPTS {
                self.burned = true;
                return Err(IdentityError::PairingBurned {
                    attempts: self.attempts,
                });
            }
            return Err(IdentityError::PairingAuthFailed);
        }

        if !sas_accepted {
            self.burned = true;
            return Err(IdentityError::SasMismatch);
        }

        self.consumed = true;
        Ok(active.peer_record.clone())
    }

    fn ensure_available(&self, now_unix: u64) -> Result<(), IdentityError> {
        if self.consumed {
            return Err(IdentityError::PairingAlreadyUsed);
        }
        if self.burned {
            return Err(IdentityError::PairingBurned {
                attempts: self.attempts,
            });
        }
        if now_unix >= self.code.expires_at_unix {
            return Err(IdentityError::PairingExpired);
        }
        Ok(())
    }
}

/// Completed initiator verification state before optional SAS confirmation.
#[derive(Debug, Clone)]
pub struct InitiatorVerification {
    /// Initiator confirmation MAC to transmit in `PairConfirm`.
    pub initiator_confirm_mac: [u8; 32],
    /// Verified peer [`DeviceRecord`] received from the responder.
    pub peer_record: DeviceRecord,
    /// Four spoken SAS words (`G15`).
    pub sas_words: [String; 4],
}

/// Initial wire output produced by [`PairingInitiator::start`].
#[derive(Debug)]
pub struct InitiatorStart {
    /// Initiator state machine to advance once `PairResponse` arrives.
    pub initiator: PairingInitiator,
    /// Random 128-bit session identifier.
    pub session_id: [u8; 16],
    /// `CPace` initiator public share (`Ya`).
    pub cpace_msg: Vec<u8>,
    /// Serialized local signed [`DeviceRecord`].
    pub local_record_bytes: Vec<u8>,
}

/// Initiator side of a `CPace` balanced-PAKE pairing handshake.
pub struct PairingInitiator {
    session_id: [u8; 16],
    local_bytes: Vec<u8>,
    cpace_state: Option<InitiatorState<CpaceRistretto255>>,
}

impl fmt::Debug for PairingInitiator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingInitiator")
            .field("session_id", &self.session_id)
            .field("pending", &self.cpace_state.is_some())
            .finish_non_exhaustive()
    }
}

impl PairingInitiator {
    /// Starts a pairing handshake toward a responder presenting `code`.
    pub fn start(code: &str, local_record: &DeviceRecord) -> Result<InitiatorStart, IdentityError> {
        local_record.verify()?;
        let mut session_id = [0u8; 16];
        fill_random_bytes(&mut session_id)?;
        let local_bytes = local_record.to_bytes()?;
        let (ya, state) =
            CpaceRistrettoProvider::start(code.as_bytes(), &session_id, &local_bytes)?;
        let initiator = Self {
            session_id,
            local_bytes: local_bytes.clone(),
            cpace_state: Some(state),
        };
        Ok(InitiatorStart {
            initiator,
            session_id,
            cpace_msg: ya,
            local_record_bytes: local_bytes,
        })
    }

    /// Processes `PairResponse`, verifying both the peer's device signature and `CPace` key confirmation MAC.
    pub fn process_response(
        &mut self,
        responder_cpace_msg: &[u8],
        responder_record_bytes: &[u8],
        responder_confirm_mac: [u8; 32],
    ) -> Result<InitiatorVerification, IdentityError> {
        let state = self
            .cpace_state
            .take()
            .ok_or(IdentityError::PairingAlreadyUsed)?;
        let peer_record = DeviceRecord::from_verified_bytes(responder_record_bytes)?;
        let mut key =
            CpaceRistrettoProvider::finish(state, responder_cpace_msg, responder_record_bytes)?;

        let expected_resp_mac = compute_confirm_mac(
            CONFIRM_DOMAIN_RESP,
            &key,
            &self.session_id,
            &self.local_bytes,
            responder_record_bytes,
        );
        if !bool::from(responder_confirm_mac.ct_eq(&expected_resp_mac)) {
            key.zeroize();
            return Err(IdentityError::PairingAuthFailed);
        }

        let initiator_confirm_mac = compute_confirm_mac(
            CONFIRM_DOMAIN_INIT,
            &key,
            &self.session_id,
            &self.local_bytes,
            responder_record_bytes,
        );
        let sas_words = derive_sas_words(&key, &self.session_id);
        key.zeroize();

        Ok(InitiatorVerification {
            initiator_confirm_mac,
            peer_record,
            sas_words,
        })
    }

    /// Enforces user SAS confirmation (`G15`), returning `Ok(peer_record)` only if `matched == true`.
    pub fn confirm_sas(
        verification: InitiatorVerification,
        matched: bool,
    ) -> Result<DeviceRecord, IdentityError> {
        if matched {
            Ok(verification.peer_record)
        } else {
            Err(IdentityError::SasMismatch)
        }
    }
}

fn compute_confirm_mac(
    domain: &[u8],
    key: &[u8; 32],
    session_id: &[u8; 16],
    init_record: &[u8],
    resp_record: &[u8],
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_keyed(key);
    hasher.update(domain);
    hasher.update(session_id);
    let init_len = u32::try_from(init_record.len()).unwrap_or(u32::MAX);
    hasher.update(&init_len.to_le_bytes());
    hasher.update(init_record);
    let resp_len = u32::try_from(resp_record.len()).unwrap_or(u32::MAX);
    hasher.update(&resp_len.to_le_bytes());
    hasher.update(resp_record);
    *hasher.finalize().as_bytes()
}

/// Derives four deterministic human-readable SAS words from the `CPace` key and transcript session ID.
#[must_use]
pub fn derive_sas_words(key: &[u8; 32], session_id: &[u8; 16]) -> [String; 4] {
    let mut hasher = blake3::Hasher::new_keyed(key);
    hasher.update(SAS_DOMAIN);
    hasher.update(session_id);
    let hash = hasher.finalize();
    let bytes = hash.as_bytes();
    [
        SAS_WORDS[usize::from(bytes[0])].to_owned(),
        SAS_WORDS[usize::from(bytes[1])].to_owned(),
        SAS_WORDS[usize::from(bytes[2])].to_owned(),
        SAS_WORDS[usize::from(bytes[3])].to_owned(),
    ]
}

/// Formats a compact pairing URI suitable for terminal display or QR encoding (§4.2).
#[must_use]
pub fn render_pairing_uri(code: &str, endpoint_id_hex: &str, display_name: &str) -> String {
    let clean_name = arc_safety::sanitize_display(display_name, 32).replace(['&', '=', ' '], "_");
    format!("arc-pair://v1?peer={endpoint_id_hex}&code={code}&name={clean_name}")
}
