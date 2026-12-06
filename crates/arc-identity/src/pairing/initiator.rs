//! The device that types the code.

use super::PakeProvider;
use super::{
    CONFIRM_DOMAIN_INIT, CONFIRM_DOMAIN_RESP, CpaceRistrettoProvider, compute_confirm_mac,
    derive_sas_words,
};
use crate::error::IdentityError;
use crate::keys::{DeviceRecord, fill_random_bytes};
use pakery_cpace::InitiatorState;
use pakery_crypto::suites::CpaceRistretto255;
use std::fmt;
use subtle::ConstantTimeEq as _;
use zeroize::Zeroize as _;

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
