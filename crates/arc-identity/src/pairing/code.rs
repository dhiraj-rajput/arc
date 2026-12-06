//! The one-time pairing code.

use super::PAIRING_TTL_SECS;
use crate::error::IdentityError;
use crate::keys::fill_random_bytes;
use std::fmt;
use zeroize::Zeroize as _;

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
