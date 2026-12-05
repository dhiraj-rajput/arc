//! Contact trust modes, display-name change tracking, device verification, and revocation (`G06`–`G10`, `G14`).

use std::collections::{BTreeMap, BTreeSet};

use arc_safety::sanitize_display;
use serde::{Deserialize, Serialize};

use crate::error::IdentityError;
use crate::keys::{DeviceRecord, fingerprint_hex, format_handle, sanitize_handle_name};

/// Default per-contact auto-accept size limit (100 MiB) when configured without explicit size.
pub const DEFAULT_AUTO_ACCEPT_MAX_BYTES: u64 = 100 * 1024 * 1024;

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

/// Revocation tombstone set tracking revoked identities (`G10`) and individual lost devices (`G14`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevocationSet {
    /// Revoked long-term identities.
    pub revoked_identities: BTreeSet<[u8; 32]>,
    /// Revoked single device public keys.
    pub revoked_devices: BTreeSet<[u8; 32]>,
}

impl RevocationSet {
    /// Marks an identity key as revoked (`G10`).
    pub fn revoke_identity(&mut self, identity_pub: [u8; 32]) {
        self.revoked_identities.insert(identity_pub);
    }

    /// Marks an individual device public key as revoked (`G14`).
    pub fn revoke_device(&mut self, device_pub: [u8; 32]) {
        self.revoked_devices.insert(device_pub);
    }

    /// Returns `true` if the identity itself is revoked.
    #[must_use]
    pub fn is_identity_revoked(&self, identity_pub: &[u8; 32]) -> bool {
        self.revoked_identities.contains(identity_pub)
    }

    /// Returns `true` if either the device key or its owning identity is revoked.
    #[must_use]
    pub fn is_device_or_owner_revoked(
        &self,
        identity_pub: &[u8; 32],
        device_pub: &[u8; 32],
    ) -> bool {
        self.revoked_identities.contains(identity_pub) || self.revoked_devices.contains(device_pub)
    }
}

/// Outcome returned when merging a verified [`DeviceRecord`] into [`TrustStore`].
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

/// In-memory contact & revocation index synchronizing easily with `ArcStore`.
#[derive(Debug, Clone, Default)]
pub struct TrustStore {
    contacts: BTreeMap<[u8; 32], ContactRecord>,
    revocations: RevocationSet,
}

impl TrustStore {
    /// Builds a [`TrustStore`] from persisted contact records and revocations.
    #[must_use]
    pub fn from_parts(contacts: Vec<ContactRecord>, revocations: RevocationSet) -> Self {
        let mut map = BTreeMap::new();
        for c in contacts {
            if !revocations.is_identity_revoked(&c.identity_pub) {
                map.insert(c.identity_pub, c);
            }
        }
        Self {
            contacts: map,
            revocations,
        }
    }

    /// Returns all active (non-revoked) contacts.
    pub fn contacts(&self) -> impl Iterator<Item = &ContactRecord> {
        self.contacts.values()
    }

    /// Returns a contact by exact identity public key.
    #[must_use]
    pub fn get(&self, identity_pub: &[u8; 32]) -> Option<&ContactRecord> {
        self.contacts.get(identity_pub)
    }

    /// Returns mutable access to a contact by identity public key.
    pub fn get_mut(&mut self, identity_pub: &[u8; 32]) -> Option<&mut ContactRecord> {
        self.contacts.get_mut(identity_pub)
    }

    /// Looks up which contact owns `device_pub`, returning `None` if unknown or revoked.
    #[must_use]
    pub fn find_by_device(&self, device_pub: &[u8; 32]) -> Option<&ContactRecord> {
        if self.revocations.revoked_devices.contains(device_pub) {
            return None;
        }
        self.contacts.values().find(|c| {
            !self.revocations.is_identity_revoked(&c.identity_pub)
                && c.devices.iter().any(|d| &d.device_pub == device_pub)
        })
    }

    /// Returns the revocation set.
    #[must_use]
    pub const fn revocations(&self) -> &RevocationSet {
        &self.revocations
    }

    /// Merges a verified [`DeviceRecord`] into the store, rejecting forged or revoked records (`G07`–`G10`, `G14`).
    pub fn merge_device_record(
        &mut self,
        record: DeviceRecord,
        now_unix: u64,
    ) -> Result<MergeOutcome, IdentityError> {
        record.verify()?;
        if self.revocations.is_identity_revoked(&record.identity_pub) {
            return Err(IdentityError::IdentityRevoked {
                fingerprint: fingerprint_hex(&record.identity_pub),
            });
        }
        if self
            .revocations
            .revoked_devices
            .contains(&record.device_pub)
        {
            return Err(IdentityError::DeviceRevoked {
                device_fingerprint: fingerprint_hex(&record.device_pub),
            });
        }

        let Some(existing) = self.contacts.get_mut(&record.identity_pub) else {
            let contact = ContactRecord::from_initial_device(record, now_unix)?;
            self.contacts.insert(contact.identity_pub, contact);
            return Ok(MergeOutcome::Added);
        };

        let new_name = sanitize_handle_name(&record.display_name);
        let mut name_change: Option<(String, String)> = None;
        if existing.display_name != new_name {
            let prev = existing.display_name.clone();
            if !existing.previous_display_names.contains(&prev) {
                existing.previous_display_names.push(prev.clone());
            }
            existing.display_name.clone_from(&new_name);
            name_change = Some((prev, new_name));
        }

        existing.updated_at_unix = now_unix;
        if let Some(pos) = existing
            .devices
            .iter()
            .position(|d| d.device_pub == record.device_pub)
        {
            existing.devices[pos] = record;
            return Ok(match name_change {
                Some((previous, current)) => MergeOutcome::DisplayNameChanged { previous, current },
                None => MergeOutcome::Updated,
            });
        }

        let dev_name = sanitize_display(&record.device_name, 32);
        existing.devices.push(record);
        Ok(match name_change {
            Some((previous, current)) => MergeOutcome::DisplayNameChanged { previous, current },
            None => MergeOutcome::NewDeviceAttached {
                device_name: dev_name,
            },
        })
    }

    /// Resolves `@name-4HEX`, full fingerprint hex, short 4-hex tag, or unique `@name` (`G06`).
    pub fn resolve_target(&self, query: &str) -> Result<&ContactRecord, IdentityError> {
        let q = query.trim();
        if q.is_empty() {
            return Err(IdentityError::ContactLookup(
                "empty contact target".to_owned(),
            ));
        }

        // Exact full fingerprint match.
        let mut exact_fp: Vec<&ContactRecord> = self
            .contacts
            .values()
            .filter(|c| c.fingerprint().eq_ignore_ascii_case(q))
            .collect();
        if exact_fp.len() == 1 {
            return Ok(exact_fp.remove(0));
        }

        // Exact handle match (@name-4HEX, case-insensitive on hex tag).
        let q_no_at = q.strip_prefix('@').unwrap_or(q);
        let mut handle_matches: Vec<&ContactRecord> = self
            .contacts
            .values()
            .filter(|c| {
                let h = c.handle();
                h.eq_ignore_ascii_case(q) || h.trim_start_matches('@').eq_ignore_ascii_case(q_no_at)
            })
            .collect();
        if handle_matches.len() == 1 {
            return Ok(handle_matches.remove(0));
        }

        // Bare display name lookup (only if unambiguous `G06`).
        let name_matches: Vec<&ContactRecord> = self
            .contacts
            .values()
            .filter(|c| c.display_name.eq_ignore_ascii_case(q_no_at))
            .collect();
        if name_matches.len() == 1 {
            return Ok(name_matches[0]);
        }
        if name_matches.len() > 1 {
            let candidates: Vec<String> = name_matches.iter().map(|c| c.handle()).collect();
            return Err(IdentityError::ContactLookup(format!(
                "ambiguous contact '{q}'; specify one of: {}",
                candidates.join(", ")
            )));
        }

        Err(IdentityError::ContactLookup(format!(
            "unknown contact '{q}'"
        )))
    }

    /// Sets trust policy for `identity_pub`.
    pub fn set_trust(
        &mut self,
        identity_pub: &[u8; 32],
        trust: TrustMode,
        fully_trusted: Option<bool>,
        now_unix: u64,
    ) -> Result<ContactRecord, IdentityError> {
        let Some(contact) = self.contacts.get_mut(identity_pub) else {
            return Err(IdentityError::ContactLookup(fingerprint_hex(identity_pub)));
        };
        contact.trust = trust;
        if let Some(ft) = fully_trusted {
            contact.fully_trusted = ft;
        }
        contact.updated_at_unix = now_unix;
        Ok(contact.clone())
    }

    /// Revokes an entire identity, purging its keys and blocking future pairing/offers (`G10`).
    pub fn revoke_identity(&mut self, identity_pub: [u8; 32]) -> Option<ContactRecord> {
        self.revocations.revoke_identity(identity_pub);
        if let Some(removed) = self.contacts.remove(&identity_pub) {
            for dev in &removed.devices {
                self.revocations.revoke_device(dev.device_pub);
            }
            Some(removed)
        } else {
            None
        }
    }

    /// Revokes a single lost/compromised device without revoking the entire identity (`G14`).
    pub fn revoke_device(
        &mut self,
        identity_pub: &[u8; 32],
        device_pub: [u8; 32],
        now_unix: u64,
    ) -> Result<bool, IdentityError> {
        self.revocations.revoke_device(device_pub);
        let Some(contact) = self.contacts.get_mut(identity_pub) else {
            return Ok(false);
        };
        let before = contact.devices.len();
        contact.devices.retain(|d| d.device_pub != device_pub);
        contact.updated_at_unix = now_unix;
        Ok(contact.devices.len() < before)
    }
}
