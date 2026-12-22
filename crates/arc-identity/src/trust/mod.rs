//! Contact trust modes, display-name change tracking, device verification, and revocation (`G06`–`G10`, `G14`).

mod model;
mod revocation;

use std::collections::BTreeMap;

use arc_safety::sanitize_display;

use crate::error::IdentityError;
use crate::keys::{DeviceRecord, fingerprint_hex, sanitize_handle_name};
use model::MAX_PREVIOUS_DISPLAY_NAMES;

pub use model::{ContactRecord, DEFAULT_AUTO_ACCEPT_MAX_BYTES, MergeOutcome, TrustMode};
pub use revocation::RevocationSet;

/// In-memory contact & revocation index synchronizing easily with `ArcStore`.
#[derive(Debug, Clone, Default)]
pub struct TrustStore {
    contacts: BTreeMap<[u8; 32], ContactRecord>,
    revocations: RevocationSet,
}

impl TrustStore {
    /// Builds a [`TrustStore`] from persisted contact records and revocations,
    /// excluding revoked identities and filtering revoked devices out of surviving contacts.
    #[must_use]
    pub fn from_parts(contacts: Vec<ContactRecord>, revocations: RevocationSet) -> Self {
        let mut map = BTreeMap::new();
        for mut c in contacts {
            if !revocations.is_identity_revoked(&c.identity_pub) {
                c.devices
                    .retain(|d| !revocations.revoked_devices.contains(&d.device_pub));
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

    /// Merges a verified [`DeviceRecord`] into the store, rejecting forged, conflicting, or revoked records (`G07`–`G10`, `G14`).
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

        // Prevent a device public key from being bound to two different identities.
        if let Some(other_owner) = self.contacts.values().find(|c| {
            c.identity_pub != record.identity_pub
                && c.devices.iter().any(|d| d.device_pub == record.device_pub)
        }) {
            return Err(IdentityError::ContactLookup(format!(
                "device {} is already bound to identity {}",
                fingerprint_hex(&record.device_pub),
                other_owner.handle()
            )));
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
                while existing.previous_display_names.len() >= MAX_PREVIOUS_DISPLAY_NAMES {
                    existing.previous_display_names.remove(0);
                }
                existing.previous_display_names.push(prev.clone());
            }
            existing.display_name.clone_from(&new_name);
            name_change = Some((prev, new_name));
        }

        existing.updated_at_unix = now_unix;
        if let Some(slot) = existing
            .devices
            .iter_mut()
            .find(|d| d.device_pub == record.device_pub)
        {
            *slot = record;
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

    /// Resolves `@name-4HEX`, full fingerprint hex, or unique `@name` (`G06`).
    pub fn resolve_target(&self, query: &str) -> Result<&ContactRecord, IdentityError> {
        let q = query.trim();
        if q.is_empty() {
            return Err(IdentityError::ContactLookup(
                "empty contact target".to_owned(),
            ));
        }

        let exact_fp: Vec<&ContactRecord> = self
            .contacts
            .values()
            .filter(|c| c.fingerprint().eq_ignore_ascii_case(q))
            .collect();
        if let [only] = exact_fp.as_slice() {
            return Ok(only);
        }

        let q_no_at = q.strip_prefix('@').unwrap_or(q);
        let handle_matches: Vec<&ContactRecord> = self
            .contacts
            .values()
            .filter(|c| {
                let h = c.handle();
                h.eq_ignore_ascii_case(q) || h.trim_start_matches('@').eq_ignore_ascii_case(q_no_at)
            })
            .collect();
        match handle_matches.as_slice() {
            [only] => return Ok(only),
            [_, _, ..] => {
                let candidates: Vec<String> = handle_matches
                    .iter()
                    .map(|c| format!("{} ({})", c.handle(), c.fingerprint()))
                    .collect();
                return Err(IdentityError::ContactLookup(format!(
                    "ambiguous handle '{q}'; specify full fingerprint: {}",
                    candidates.join(", ")
                )));
            }
            [] => {}
        }

        let name_matches: Vec<&ContactRecord> = self
            .contacts
            .values()
            .filter(|c| c.display_name.eq_ignore_ascii_case(q_no_at))
            .collect();
        match name_matches.as_slice() {
            [only] => Ok(only),
            [_, _, ..] => {
                let candidates: Vec<String> = name_matches.iter().map(|c| c.handle()).collect();
                Err(IdentityError::ContactLookup(format!(
                    "ambiguous contact '{q}'; specify one of: {}",
                    candidates.join(", ")
                )))
            }
            [] => Err(IdentityError::ContactLookup(format!(
                "unknown contact '{q}'"
            ))),
        }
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
