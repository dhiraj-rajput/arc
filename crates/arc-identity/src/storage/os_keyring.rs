//! The operating system keyring.

use super::KeyStorage;
use crate::error::IdentityError;
use crate::keys::{DeviceKeypair, IdentityKeypair};
use zeroize::Zeroizing;

const KEYRING_SERVICE: &str = "arc-share";

/// Native OS keyring store backed by `keyring` (`Keychain` / `Credential Manager` / `Secret Service`).
#[derive(Debug, Clone)]
pub struct OsKeyringStore {
    namespace: String,
}

impl OsKeyringStore {
    /// Creates an OS keyring store isolated by `namespace` (e.g., hashed `data_dir` path).
    #[must_use]
    pub fn new(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
        }
    }

    /// Probes whether the host OS keyring backend is initialized and usable (`G12`).
    pub fn probe_available(&self) -> Result<(), IdentityError> {
        if let Err(err) = keyring::Entry::store_status() {
            return Err(IdentityError::Keyring(err.to_string()));
        }
        let account = format!("{}-probe", self.namespace);
        let entry = keyring::Entry::new(KEYRING_SERVICE, &account)
            .map_err(|e| IdentityError::Keyring(e.to_string()))?;
        match entry.get_secret() {
            Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(IdentityError::Keyring(err.to_string())),
        }
    }

    fn load_32(&self, kind: &str) -> Result<Option<[u8; 32]>, IdentityError> {
        let account = format!("{}-{kind}", self.namespace);
        let entry = keyring::Entry::new(KEYRING_SERVICE, &account)
            .map_err(|e| IdentityError::Keyring(e.to_string()))?;
        match entry.get_secret() {
            Ok(bytes) => {
                let b = Zeroizing::new(bytes);
                let arr = <[u8; 32]>::try_from(b.as_slice()).map_err(|_| {
                    IdentityError::KeyStoreCorrupt {
                        path: format!("keyring:{account}"),
                        reason: "expected 32-byte key".to_owned(),
                    }
                })?;
                Ok(Some(arr))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(IdentityError::Keyring(err.to_string())),
        }
    }

    fn save_32(&self, kind: &str, bytes: &[u8; 32]) -> Result<(), IdentityError> {
        let account = format!("{}-{kind}", self.namespace);
        let entry = keyring::Entry::new(KEYRING_SERVICE, &account)
            .map_err(|e| IdentityError::Keyring(e.to_string()))?;
        entry
            .set_secret(bytes)
            .map_err(|e| IdentityError::Keyring(e.to_string()))
    }
}

impl KeyStorage for OsKeyringStore {
    fn load_identity(&self) -> Result<Option<IdentityKeypair>, IdentityError> {
        Ok(self
            .load_32("identity")?
            .map(IdentityKeypair::from_secret_bytes))
    }

    fn save_identity(&self, identity: &IdentityKeypair) -> Result<(), IdentityError> {
        self.save_32("identity", identity.secret_bytes())
    }

    fn load_device(&self) -> Result<Option<DeviceKeypair>, IdentityError> {
        Ok(self
            .load_32("device")?
            .map(DeviceKeypair::from_secret_bytes))
    }

    fn save_device(&self, device: &DeviceKeypair) -> Result<(), IdentityError> {
        self.save_32("device", device.secret_bytes())
    }
}
