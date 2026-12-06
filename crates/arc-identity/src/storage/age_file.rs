//! Passphrase-encrypted key file.

use super::{KeyStorage, check_keyfile_permissions, open_private_file};
use crate::error::IdentityError;
use crate::keys::{DeviceKeypair, IdentityKeypair};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::{self};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct KeyBundleFile {
    version: u8,
    identity_secret: Option<[u8; 32]>,
    device_secret: Option<[u8; 32]>,
}

/// Passphrase-encrypted keyfile store using `age::scrypt` with strict `0600` Unix mode enforcement (`G11`).
#[derive(Clone)]
pub struct AgeFileKeyStore {
    path: PathBuf,
    passphrase: Zeroizing<String>,
}

impl fmt::Debug for AgeFileKeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgeFileKeyStore")
            .field("path", &self.path)
            .field("passphrase", &"[REDACTED]")
            .finish()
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
        })
    }

    /// Returns the filesystem path to the encrypted keyfile.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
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

        let tmp_name = format!(
            ".{}.tmp.{}",
            self.path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("identity"),
            std::process::id()
        );
        let tmp_path = self.path.with_file_name(tmp_name);
        {
            let mut file = open_private_file(&tmp_path)?;
            file.write_all(&ciphertext)?;
            file.sync_all()?;
        }
        fs::rename(&tmp_path, &self.path)?;
        Ok(())
    }
}

impl KeyStorage for AgeFileKeyStore {
    fn load_identity(&self) -> Result<Option<IdentityKeypair>, IdentityError> {
        Ok(self
            .read_bundle()?
            .and_then(|b| b.identity_secret.map(IdentityKeypair::from_secret_bytes)))
    }

    fn save_identity(&self, identity: &IdentityKeypair) -> Result<(), IdentityError> {
        let mut bundle = self.read_bundle()?.unwrap_or(KeyBundleFile {
            version: 1,
            identity_secret: None,
            device_secret: None,
        });
        bundle.identity_secret = Some(*identity.secret_bytes());
        self.write_bundle(&bundle)
    }

    fn load_device(&self) -> Result<Option<DeviceKeypair>, IdentityError> {
        Ok(self
            .read_bundle()?
            .and_then(|b| b.device_secret.map(DeviceKeypair::from_secret_bytes)))
    }

    fn save_device(&self, device: &DeviceKeypair) -> Result<(), IdentityError> {
        let mut bundle = self.read_bundle()?.unwrap_or(KeyBundleFile {
            version: 1,
            identity_secret: None,
            device_secret: None,
        });
        bundle.device_secret = Some(*device.secret_bytes());
        self.write_bundle(&bundle)
    }
}
