//! In-memory keys for tests.

use super::KeyStorage;
use crate::error::IdentityError;
use crate::keys::{DeviceKeypair, IdentityKeypair};
use std::fmt;
#[cfg(any(test, feature = "test-util"))]
use std::sync::Mutex;

#[cfg(any(test, feature = "test-util"))]
/// Ephemeral in-memory key store for deterministic tests.
#[derive(Default)]
pub struct MemoryKeyStore {
    inner: Mutex<(Option<IdentityKeypair>, Option<DeviceKeypair>)>,
}

#[cfg(any(test, feature = "test-util"))]
impl fmt::Debug for MemoryKeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryKeyStore").finish_non_exhaustive()
    }
}

#[cfg(any(test, feature = "test-util"))]
impl KeyStorage for MemoryKeyStore {
    fn load_identity(&self) -> Result<Option<IdentityKeypair>, IdentityError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| IdentityError::Crypto("memory keystore poisoned".to_owned()))?;
        Ok(guard.0.clone())
    }

    fn save_identity(&self, identity: &IdentityKeypair) -> Result<(), IdentityError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| IdentityError::Crypto("memory keystore poisoned".to_owned()))?;
        guard.0 = Some(identity.clone());
        Ok(())
    }

    fn load_device(&self) -> Result<Option<DeviceKeypair>, IdentityError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| IdentityError::Crypto("memory keystore poisoned".to_owned()))?;
        Ok(guard.1.clone())
    }

    fn save_device(&self, device: &DeviceKeypair) -> Result<(), IdentityError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| IdentityError::Crypto("memory keystore poisoned".to_owned()))?;
        guard.1 = Some(device.clone());
        Ok(())
    }
}
