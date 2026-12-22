//! Contact trust modes, contact records, and merge outcome types.

use serde::{Deserialize, Serialize};

use crate::error::IdentityError;
use crate::keys::{DeviceRecord, fingerprint_hex, format_handle, sanitize_handle_name};

/// Default per-contact auto-accept size limit (100 MiB) when configured without explicit size.
pub const DEFAULT_AUTO_ACCEPT_MAX_BYTES: u64 = 100 * 1024 * 1024;

/// Maximum number of historical display names retained per contact.
pub(super) const MAX_PREVIOUS_DISPLAY_NAMES: usize = 16;

/// Per-contact authorization mode (§4.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TrustMode {
    /// Every incoming offer prompts explicitly (§4.3 default).
    #[default]
    Ask,
    /// Automatically accept offers matching all rules (`H12`–`H13`).
    AutoAccept {
        /// Maximum allowed offer total bytes (`0` means unlimited).
        max_bytes: u64,
        /// Optional lowercase extension allow-list (empty allows any extension).
        allowed_extensions: Vec<String>,
        /// Optional destination folder override.
        dest_dir: Option<String>,
    },
    /// Time-boxed drop-box kiosk mode secured by hashed daily code.
    DropBox {
        /// BLAKE3 hash of the drop-box token.
        code_hash: [u8; 32],
        /// Expiration timestamp in Unix seconds.
        expires_at_unix: u64,
    },
    /// Silently drop all offers with no notification (§4.3, §6.4).
    Block,
}

impl TrustMode {
    /// Returns a compact stable label for UI/IPC display.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AutoAccept { .. } => "auto-accept",
            Self::DropBox { .. } => "drop-box",
            Self::Block => "block",
        }
    }
}

/// Trusted contact persisted in `ArcStore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactRecord {
    /// Long-term Ed25519 identity public key.
    pub identity_pub: [u8; 32],
    /// Latest sanitized display name (`G07`).
    pub display_name: String,
    /// Earlier observed display names when contact renames (`G07`).
    pub previous_display_names: Vec<String>,
    /// Verified signed device records belonging to this contact (`G08`).
    pub devices: Vec<DeviceRecord>,
    /// Active authorization mode (§4.3).
    pub trust: TrustMode,
    /// If true, skips OS quarantine marking (`C19`).
    pub fully_trusted: bool,
    /// Creation timestamp (Unix seconds).
    pub added_at_unix: u64,
    /// Last modification timestamp (Unix seconds).
    pub updated_at_unix: u64,
}

impl ContactRecord {
    /// Creates a new contact in [`TrustMode::Ask`] from a verified initial [`DeviceRecord`].
    pub fn from_initial_device(record: DeviceRecord, now_unix: u64) -> Result<Self, IdentityError> {
        record.verify()?;
        let display_name = sanitize_handle_name(&record.display_name);
        Ok(Self {
            identity_pub: record.identity_pub,
            display_name,
            previous_display_names: Vec::new(),
            devices: vec![record],
            trust: TrustMode::Ask,
            fully_trusted: false,
            added_at_unix: now_unix,
            updated_at_unix: now_unix,
        })
    }

    /// Returns the contact's full 64-character hex identity fingerprint.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        fingerprint_hex(&self.identity_pub)
    }

    /// Returns `@name-4HEX`.
    #[must_use]
    pub fn handle(&self) -> String {
        format_handle(&self.display_name, &self.identity_pub)
    }

    /// Encodes this record as `postcard` bytes for persistence.
    pub fn to_bytes(&self) -> Result<Vec<u8>, IdentityError> {
        postcard::to_allocvec(self).map_err(|e| IdentityError::Serialization(e.to_string()))
    }

    /// Decodes a contact record from `postcard` bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, IdentityError> {
        postcard::from_bytes(bytes).map_err(|e| IdentityError::Serialization(e.to_string()))
    }
}

/// Outcome returned when merging a verified [`DeviceRecord`] into [`crate::TrustStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    /// Contact was newly added.
    Added,
    /// A brand-new device signed by a known contact was verified and attached (`G08`).
    NewDeviceAttached {
        /// Human-readable device label.
        device_name: String,
    },
    /// Existing contact changed display name while keeping the same fingerprint (`G07`).
    DisplayNameChanged {
        /// Previous sanitized display name.
        previous: String,
        /// New sanitized display name.
        current: String,
    },
    /// Existing device metadata refreshed with no security-relevant change.
    Updated,
}
