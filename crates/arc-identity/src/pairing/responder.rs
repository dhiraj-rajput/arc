//! The device that shows the code.

use std::fmt;

use subtle::ConstantTimeEq as _;
use zeroize::Zeroize as _;

use super::{
    CONFIRM_DOMAIN_INIT, CONFIRM_DOMAIN_RESP, CpaceRistrettoProvider, MAX_PAIRING_ATTEMPTS,
    PairingCode, compute_confirm_mac, derive_sas_words,
};
use crate::error::IdentityError;
use crate::keys::DeviceRecord;

/// How long an unconfirmed pairing session blocks other peers from attempting the code.
pub const PAIRING_SESSION_TIMEOUT_SECS: u64 = 30;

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
}

impl Drop for PendingResponderConfirm {
    fn drop(&mut self) {
        self.initiator_confirm_mac.zeroize();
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

        let peer_record = match &self.active_session {
            Some(active)
                if now_unix
                    < active
                        .started_at_unix
                        .saturating_add(PAIRING_SESSION_TIMEOUT_SECS) =>
            {
                let candidate = DeviceRecord::from_verified_bytes(peer_record_bytes)
                    .map_err(|_| IdentityError::PairingBusy)?;
                // Allow the same device to retry immediately (e.g. after a mistyped code whose
                // PairReject was lost), while still rejecting concurrent different peers (`G05`).
                if candidate.device_pub != active.peer_record.device_pub {
                    return Err(IdentityError::PairingBusy);
                }
                self.active_session = None;
                Some(candidate)
            }
            Some(_) => {
                self.active_session = None;
                None
            }
            None => None,
        };

        if self.attempts >= MAX_PAIRING_ATTEMPTS {
            self.burned = true;
            return Err(IdentityError::PairingBurned {
                attempts: self.attempts,
            });
        }
        // Every `PairInit` is one guess at the code, whether or not the peer ever confirms.
        self.attempts = self.attempts.saturating_add(1);

        let peer_record = match peer_record {
            Some(verified) => verified,
            None => DeviceRecord::from_verified_bytes(peer_record_bytes)?,
        };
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
        key.zeroize();

        self.active_session = Some(PendingResponderConfirm {
            started_at_unix: now_unix,
            session_id,
            initiator_confirm_mac: expected_init_mac,
            peer_record: peer_record.clone(),
        });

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
        if now_unix
            >= active
                .started_at_unix
                .saturating_add(PAIRING_SESSION_TIMEOUT_SECS)
        {
            return Err(IdentityError::PairingExpired);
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
