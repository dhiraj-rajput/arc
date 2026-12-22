//! Signed device records, fingerprints, and sanitized `@name-4HEX` handle formatting.

use arc_safety::sanitize_display;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::error::IdentityError;

const DEVICE_RECORD_DOMAIN: &[u8] = b"arc/device-record/v1";
pub(crate) const HANDLE_NAME_MAX_WIDTH: usize = 32;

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

pub(super) fn device_record_signing_bytes(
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
