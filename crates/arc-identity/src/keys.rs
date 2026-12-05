//! Long-term Ed25519 identity keys, per-device keys, signed device records, and `age` backups.

use std::fmt;

use arc_safety::sanitize_display;
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use rand::TryRng as _;
use rand::rngs::SysRng;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::IdentityError;

const DEVICE_RECORD_DOMAIN: &[u8] = b"arc/device-record/v1";
const HANDLE_NAME_MAX_WIDTH: usize = 32;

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
        let clean_device = sanitize_display(device_name, HANDLE_NAME_MAX_WIDTH);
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

/// Signed attestation binding a device's public key to a person's long-term identity key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    /// Long-term Ed25519 public key of the identity owner.
    pub identity_pub: [u8; 32],
    /// Per-device Ed25519 public key (also matches the device's transport key fingerprint when linked).
    pub device_pub: [u8; 32],
    /// Display name chosen by the identity owner (sanitized for terminal safety).
    pub display_name: String,
    /// Machine label (e.g., hostname).
    pub device_name: String,
    /// Creation timestamp (Unix seconds).
    pub created_at_unix: u64,
    /// 64-byte Ed25519 signature made by `identity_pub` over canonical record bytes.
    pub signature: Vec<u8>,
}

impl DeviceRecord {
    /// Verifies the Ed25519 signature against `self.identity_pub` (`G09`).
    pub fn verify(&self) -> Result<(), IdentityError> {
        if self.signature.len() != 64 {
            return Err(IdentityError::ForgedDeviceRecord);
        }
        let Ok(sig_bytes) = <[u8; 64]>::try_from(self.signature.as_slice()) else {
            return Err(IdentityError::ForgedDeviceRecord);
        };
        let verifying = VerifyingKey::from_bytes(&self.identity_pub)
            .map_err(|_| IdentityError::ForgedDeviceRecord)?;
        let signature = Signature::from_bytes(&sig_bytes);
        let payload = device_record_signing_bytes(
            &self.identity_pub,
            &self.device_pub,
            &self.display_name,
            &self.device_name,
            self.created_at_unix,
        );
        verifying
            .verify_strict(&payload, &signature)
            .map_err(|_| IdentityError::ForgedDeviceRecord)
    }

    /// Returns the formatted handle (`@name-4HEX`) for this record.
    #[must_use]
    pub fn handle(&self) -> String {
        format_handle(&self.display_name, &self.identity_pub)
    }

    /// Serializes this record using `postcard` for wire exchange or storage.
    pub fn to_bytes(&self) -> Result<Vec<u8>, IdentityError> {
        postcard::to_allocvec(self).map_err(|e| IdentityError::Serialization(e.to_string()))
    }

    /// Decodes a `DeviceRecord` from `postcard` bytes and verifies its signature immediately.
    pub fn from_verified_bytes(bytes: &[u8]) -> Result<Self, IdentityError> {
        let record: Self =
            postcard::from_bytes(bytes).map_err(|e| IdentityError::Serialization(e.to_string()))?;
        record.verify()?;
        Ok(record)
    }
}

/// Computes the canonical BLAKE3 hex fingerprint of a 32-byte public key.
#[must_use]
pub fn fingerprint_hex(pub_key: &[u8; 32]) -> String {
    let digest = blake3::hash(pub_key);
    digest.to_hex().to_string()
}

/// Computes the 4-character uppercase hex short tag of a 32-byte public key (`7F3A`).
#[must_use]
pub fn short_tag(pub_key: &[u8; 32]) -> String {
    let digest = blake3::hash(pub_key);
    let b = digest.as_bytes();
    format!("{:02X}{:02X}", b[0], b[1])
}

/// Sanitizes an arbitrary display name into a clean terminal-safe slug for `@name-4HEX` handles.
#[must_use]
pub fn sanitize_handle_name(display_name: &str) -> String {
    let clean = sanitize_display(display_name, HANDLE_NAME_MAX_WIDTH);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        "arc-user".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Formats `@<display>-<4HEX>` for display and handle lookup (§4.1).
#[must_use]
pub fn format_handle(display_name: &str, identity_pub: &[u8; 32]) -> String {
    let name = sanitize_handle_name(display_name);
    let tag = short_tag(identity_pub);
    format!("@{name}-{tag}")
}

fn device_record_signing_bytes(
    identity_pub: &[u8; 32],
    device_pub: &[u8; 32],
    display_name: &str,
    device_name: &str,
    created_at_unix: u64,
) -> Vec<u8> {
    let cap = DEVICE_RECORD_DOMAIN
        .len()
        .saturating_add(88)
        .saturating_add(display_name.len())
        .saturating_add(device_name.len());
    let mut out = Vec::with_capacity(cap);
    out.extend_from_slice(DEVICE_RECORD_DOMAIN);
    out.extend_from_slice(identity_pub);
    out.extend_from_slice(device_pub);
    out.extend_from_slice(&created_at_unix.to_le_bytes());
    let disp_bytes = display_name.as_bytes();
    let disp_len = u32::try_from(disp_bytes.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&disp_len.to_le_bytes());
    out.extend_from_slice(disp_bytes);
    let dev_bytes = device_name.as_bytes();
    let dev_len = u32::try_from(dev_bytes.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&dev_len.to_le_bytes());
    out.extend_from_slice(dev_bytes);
    out
}

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct BackupPayload {
    version: u8,
    identity_secret: [u8; 32],
}

/// Exports the long-term identity keypair encrypted with `passphrase` via `age::scrypt` (`G13`).
pub fn export_identity_backup(
    identity: &IdentityKeypair,
    passphrase: &str,
) -> Result<Vec<u8>, IdentityError> {
    if passphrase.is_empty() {
        return Err(IdentityError::PassphraseRequired);
    }
    let payload = BackupPayload {
        version: 1,
        identity_secret: *identity.secret_bytes(),
    };
    let encoded = Zeroizing::new(
        postcard::to_allocvec(&payload).map_err(|e| IdentityError::Serialization(e.to_string()))?,
    );
    let secret = age::secrecy::SecretString::from(passphrase.to_owned());
    let recipient = age::scrypt::Recipient::new(secret);
    age::encrypt(&recipient, &encoded)
        .map_err(|e| IdentityError::Crypto(format!("age backup encrypt failed: {e}")))
}

/// Decrypts and restores an [`IdentityKeypair`] from an `age`-encrypted backup (`G13`).
pub fn import_identity_backup(
    ciphertext: &[u8],
    passphrase: &str,
) -> Result<IdentityKeypair, IdentityError> {
    if passphrase.is_empty() {
        return Err(IdentityError::PassphraseRequired);
    }
    let secret = age::secrecy::SecretString::from(passphrase.to_owned());
    let identity = age::scrypt::Identity::new(secret);
    let plaintext = Zeroizing::new(
        age::decrypt(&identity, ciphertext)
            .map_err(|e| IdentityError::Crypto(format!("age backup decrypt failed: {e}")))?,
    );
    let payload: BackupPayload = postcard::from_bytes(&plaintext)
        .map_err(|e| IdentityError::Serialization(e.to_string()))?;
    if payload.version != 1 {
        return Err(IdentityError::Serialization(format!(
            "unsupported backup version {}",
            payload.version
        )));
    }
    Ok(IdentityKeypair::from_secret_bytes(payload.identity_secret))
}
