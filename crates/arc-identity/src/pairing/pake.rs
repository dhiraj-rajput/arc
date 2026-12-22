//! The password-authenticated key exchange (`CPace-Ristretto255`).

use pakery_cpace::{CpaceInitiator, CpaceMode, CpaceOutput, CpaceResponder, InitiatorState};
use pakery_crypto::suites::CpaceRistretto255;
use rand::SeedableRng as _;
use rand::rngs::StdRng;

use crate::error::IdentityError;
use crate::keys::random_secret_bytes;

const CHANNEL_ID: &[u8] = b"arc/pair/v1";

/// Production CPace-Ristretto255 balanced PAKE provider backed by `pakery-cpace`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CpaceRistrettoProvider;

impl CpaceRistrettoProvider {
    /// Initiates a balanced PAKE exchange, returning `(wire_share_a, state)`.
    pub fn start(
        secret: &[u8],
        sid: &[u8],
        ad_a: &[u8],
    ) -> Result<(Vec<u8>, InitiatorState<CpaceRistretto255>), IdentityError> {
        let mut rng = fallible_csprng()?;
        CpaceInitiator::<CpaceRistretto255>::start(secret, CHANNEL_ID, sid, ad_a, &mut rng)
            .map_err(|e| IdentityError::Crypto(format!("CPace start failed: {e}")))
    }

    /// Responds to `wire_share_a`, returning `(wire_share_b, shared_key)`.
    pub fn respond(
        wire_share_a: &[u8],
        secret: &[u8],
        sid: &[u8],
        ad_a: &[u8],
        ad_b: &[u8],
    ) -> Result<(Vec<u8>, [u8; 32]), IdentityError> {
        let mut rng = fallible_csprng()?;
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

    /// Completes the initiator side using `wire_share_b`, returning `shared_key`.
    pub fn finish(
        state: InitiatorState<CpaceRistretto255>,
        wire_share_b: &[u8],
        ad_b: &[u8],
    ) -> Result<[u8; 32], IdentityError> {
        let output = state
            .finish(wire_share_b, ad_b, CpaceMode::Symmetric)
            .map_err(|e| IdentityError::Crypto(format!("CPace finish failed: {e}")))?;
        output_key(&output)
    }
}

fn fallible_csprng() -> Result<StdRng, IdentityError> {
    let seed = random_secret_bytes()?;
    Ok(StdRng::from_seed(*seed))
}

fn output_key(output: &CpaceOutput) -> Result<[u8; 32], IdentityError> {
    let raw = output.isk.as_bytes();
    let slice = raw
        .get(..32)
        .ok_or_else(|| IdentityError::Crypto("CPace ISK too short".to_owned()))?;
    let mut key = [0u8; 32];
    key.copy_from_slice(slice);
    Ok(key)
}
