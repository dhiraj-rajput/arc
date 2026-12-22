//! Passphrase-encrypted key file.

use std::fmt::{self, Write as _};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::{KeyStorage, check_keyfile_permissions, open_private_file};
use crate::error::IdentityError;
use crate::keys::{DeviceKeypair, IdentityKeypair, fill_random_bytes};

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct KeyBundleFile {
    version: u8,
    identity_secret: Option<[u8; 32]>,
    device_secret: Option<[u8; 32]>,
}

struct TempFileGuard {
    path: PathBuf,
    active: bool,
}

impl TempFileGuard {
    const fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Passphrase-encrypted keyfile store using `age::scrypt` with strict `0600` Unix mode enforcement (`G11`).
#[derive(Clone)]
pub struct AgeFileKeyStore {
    path: PathBuf,
    passphrase: Zeroizing<String>,
    io_lock: Arc<Mutex<()>>,
}

impl fmt::Debug for AgeFileKeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgeFileKeyStore")
            .field("path", &self.path)
            .field("passphrase", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl AgeFileKeyStore {
    /// Creates a handle targeting `path` encrypted under `passphrase`.
    pub fn new(path: PathBuf, passphrase: impl Into<String>) -> Result<Self, IdentityError> {
        let pass = passphrase.into();
        if pass.is_empty() {
            return Err(IdentityError::PassphraseRequired);
        }
        Ok(Self {
            path,
            passphrase: Zeroizing::new(pass),
            io_lock: Arc::new(Mutex::new(())),
        })
    }

    /// Returns the filesystem path to the encrypted keyfile.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock_io(&self) -> Result<std::sync::MutexGuard<'_, ()>, IdentityError> {
        self.io_lock
            .lock()
            .map_err(|_| IdentityError::Crypto("keyfile mutex poisoned".to_owned()))
    }

    fn read_bundle(&self) -> Result<Option<KeyBundleFile>, IdentityError> {
        if !self.path.exists() {
            return Ok(None);
        }
        check_keyfile_permissions(&self.path)?;
        let ciphertext = fs::read(&self.path)?;
        if ciphertext.is_empty() {
            return Err(IdentityError::KeyStoreCorrupt {
                path: self.path.display().to_string(),
                reason: "key file is empty".to_owned(),
            });
        }
        let secret = age::secrecy::SecretString::from(self.passphrase.as_str().to_owned());
        let id = age::scrypt::Identity::new(secret);
        let plaintext = Zeroizing::new(age::decrypt(&id, &ciphertext).map_err(|e| {
            IdentityError::KeyStoreCorrupt {
                path: self.path.display().to_string(),
                reason: format!("wrong passphrase or corrupted ciphertext: {e}"),
            }
        })?);
        let bundle: KeyBundleFile =
            postcard::from_bytes(&plaintext).map_err(|e| IdentityError::KeyStoreCorrupt {
                path: self.path.display().to_string(),
                reason: format!("malformed key bundle: {e}"),
            })?;
        if bundle.version != 1 {
            return Err(IdentityError::KeyStoreCorrupt {
                path: self.path.display().to_string(),
                reason: format!("unsupported key bundle version {}", bundle.version),
            });
        }
        Ok(Some(bundle))
    }

    fn write_bundle(&self, bundle: &KeyBundleFile) -> Result<(), IdentityError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        if self.path.exists() {
            check_keyfile_permissions(&self.path)?;
        }
        let encoded = Zeroizing::new(
            postcard::to_allocvec(bundle)
                .map_err(|e| IdentityError::Serialization(e.to_string()))?,
        );
        let secret = age::secrecy::SecretString::from(self.passphrase.as_str().to_owned());
        let recipient = age::scrypt::Recipient::new(secret);
        let ciphertext = age::encrypt(&recipient, &encoded)
            .map_err(|e| IdentityError::Crypto(format!("age encrypt failed: {e}")))?;

        let mut nonce = [0u8; 8];
        fill_random_bytes(&mut nonce)?;
        let mut nonce_hex = String::with_capacity(16);
        for b in nonce {
            let _ = write!(nonce_hex, "{b:02x}");
        }
        let base = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("identity");
        let tmp_path = self.path.with_file_name(format!(".{base}.tmp.{nonce_hex}"));
        let mut cleanup = TempFileGuard::new(tmp_path.clone());
        {
            let mut file = open_private_file(&tmp_path)?;
            file.write_all(&ciphertext)?;
            file.sync_all()?;
        }
        fs::rename(&tmp_path, &self.path)?;
        cleanup.disarm();
        Ok(())
    }
}

impl KeyStorage for AgeFileKeyStore {
    fn load_identity(&self) -> Result<Option<IdentityKeypair>, IdentityError> {
        let _guard = self.lock_io()?;
        Ok(self
            .read_bundle()?
            .and_then(|b| b.identity_secret.map(IdentityKeypair::from_secret_bytes)))
    }

    fn save_identity(&self, identity: &IdentityKeypair) -> Result<(), IdentityError> {
        let _guard = self.lock_io()?;
        let mut bundle = self.read_bundle()?.unwrap_or(KeyBundleFile {
            version: 1,
            identity_secret: None,
            device_secret: None,
        });
        bundle.identity_secret = Some(*identity.secret_bytes());
        self.write_bundle(&bundle)
    }

    fn load_device(&self) -> Result<Option<DeviceKeypair>, IdentityError> {
        let _guard = self.lock_io()?;
        Ok(self
            .read_bundle()?
            .and_then(|b| b.device_secret.map(DeviceKeypair::from_secret_bytes)))
    }

    fn save_device(&self, device: &DeviceKeypair) -> Result<(), IdentityError> {
        let _guard = self.lock_io()?;
        let mut bundle = self.read_bundle()?.unwrap_or(KeyBundleFile {
            version: 1,
            identity_secret: None,
            device_secret: None,
        });
        bundle.device_secret = Some(*device.secret_bytes());
        self.write_bundle(&bundle)
    }
}
