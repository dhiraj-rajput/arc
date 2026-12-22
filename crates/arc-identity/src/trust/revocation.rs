//! Revocation tombstone set tracking revoked identities (`G10`) and lost devices (`G14`).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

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
