//! The password-authenticated key exchange.

use crate::error::IdentityError;
use pakery_cpace::{CpaceInitiator, CpaceMode, CpaceOutput, CpaceResponder, InitiatorState};
use pakery_crypto::suites::CpaceRistretto255;
use rand::rngs::SysRng;
use rand_core::UnwrapErr;

const CHANNEL_ID: &[u8] = b"arc/pair/v1";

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
