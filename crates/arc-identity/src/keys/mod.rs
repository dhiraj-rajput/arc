//! Long-term Ed25519 identity keys, per-device keys, signed device records, and `age` backups.

mod backup;
mod record;

use std::fmt;

use ed25519_dalek::{Signer as _, SigningKey};
use rand::TryRng as _;
use rand::rngs::SysRng;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::IdentityError;
use record::device_record_signing_bytes;

pub use backup::{export_identity_backup, import_identity_backup};
pub(crate) use record::HANDLE_NAME_MAX_WIDTH;
pub use record::{DeviceRecord, fingerprint_hex, format_handle, sanitize_handle_name, short_tag};

/// Generates 32 cryptographically random bytes from the OS CSPRNG.
pub(crate) fn random_secret_bytes() -> Result<Zeroizing<[u8; 32]>, IdentityError> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    SysRng
        .try_fill_bytes(&mut *bytes)
        .map_err(|e| IdentityError::Crypto(format!("OS CSPRNG failed: {e}")))?;
    Ok(bytes)
}

/// Generates `N` random bytes using the OS CSPRNG.
pub(crate) fn fill_random_bytes(buf: &mut [u8]) -> Result<(), IdentityError> {
    SysRng
        .try_fill_bytes(buf)
        .map_err(|e| IdentityError::Crypto(format!("OS CSPRNG failed: {e}")))
}

/// Long-term Ed25519 identity keypair representing a person (`@name-4HEX`).
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct IdentityKeypair {
    secret: [u8; 32],
}

impl fmt::Debug for IdentityKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdentityKeypair")
            .field("fingerprint", &fingerprint_hex(&self.public_bytes()))
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

impl IdentityKeypair {
    /// Generates a fresh Ed25519 identity keypair from the OS CSPRNG.
    pub fn generate() -> Result<Self, IdentityError> {
        let secret = random_secret_bytes()?;
        Ok(Self { secret: *secret })
    }

    /// Reconstructs an identity keypair from a raw 32-byte Ed25519 secret seed.
    #[must_use]
    pub const fn from_secret_bytes(secret: [u8; 32]) -> Self {
        Self { secret }
    }

    /// Returns the raw 32-byte secret seed (sensitive material).
    #[must_use]
    pub const fn secret_bytes(&self) -> &[u8; 32] {
        &self.secret
    }

    /// Returns the 32-byte Ed25519 public key.
    #[must_use]
    pub fn public_bytes(&self) -> [u8; 32] {
        SigningKey::from_bytes(&self.secret)
            .verifying_key()
            .to_bytes()
    }

    /// Returns the full 64-character lowercase BLAKE3 hex fingerprint of the identity public key.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        fingerprint_hex(&self.public_bytes())
    }

    /// Returns the 4-character uppercase hex tag derived from the fingerprint.
    #[must_use]
    pub fn short_tag(&self) -> String {
        short_tag(&self.public_bytes())
    }

    /// Formats a safe handle (`@name-4HEX`) for `display_name`.
    #[must_use]
    pub fn handle(&self, display_name: &str) -> String {
        format_handle(display_name, &self.public_bytes())
    }

    /// Signs an arbitrary per-device Ed25519 public key and metadata into a [`DeviceRecord`].
    #[must_use]
    pub fn sign_device(
        &self,
        device_pub: [u8; 32],
        display_name: &str,
        device_name: &str,
        created_at_unix: u64,
    ) -> DeviceRecord {
        let signing = SigningKey::from_bytes(&self.secret);
        let identity_pub = signing.verifying_key().to_bytes();
        let clean_display = sanitize_handle_name(display_name);
        let clean_device = arc_safety::sanitize_display(device_name, HANDLE_NAME_MAX_WIDTH);
        let payload = device_record_signing_bytes(
            &identity_pub,
            &device_pub,
            &clean_display,
            &clean_device,
            created_at_unix,
        );
        let sig = signing.sign(&payload);
        DeviceRecord {
            identity_pub,
            device_pub,
            display_name: clean_display,
            device_name: clean_device,
            created_at_unix,
            signature: sig.to_bytes().to_vec(),
        }
    }
}

/// Per-install Ed25519 device keypair representing a single machine.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DeviceKeypair {
    secret: [u8; 32],
}

impl fmt::Debug for DeviceKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceKeypair")
            .field("public_hex", &fingerprint_hex(&self.public_bytes()))
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

impl DeviceKeypair {
    /// Generates a fresh per-device Ed25519 keypair from the OS CSPRNG.
    pub fn generate() -> Result<Self, IdentityError> {
        let secret = random_secret_bytes()?;
        Ok(Self { secret: *secret })
    }

    /// Reconstructs a device keypair from raw 32-byte Ed25519 secret seed bytes.
    #[must_use]
    pub const fn from_secret_bytes(secret: [u8; 32]) -> Self {
        Self { secret }
    }

    /// Returns the raw 32-byte secret seed.
    #[must_use]
    pub const fn secret_bytes(&self) -> &[u8; 32] {
        &self.secret
    }

    /// Returns the 32-byte Ed25519 device public key.
    #[must_use]
    pub fn public_bytes(&self) -> [u8; 32] {
        SigningKey::from_bytes(&self.secret)
            .verifying_key()
            .to_bytes()
    }
}
