//! Key storage adapters: OS keyring first (`keyring`), passphrase-encrypted `age` file fallback (`G11`–`G12`).

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
#[cfg(any(test, feature = "test-util"))]
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tracing::warn;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::IdentityError;
use crate::keys::{DeviceKeypair, IdentityKeypair};

const KEYRING_SERVICE: &str = "arc-share";
const IDENTITY_FILENAME: &str = "identity.key.age";

/// Abstract persistence boundary for identity + per-device private keys (§4.6, Decision D8).
pub trait KeyStorage: Send + Sync {
    /// Loads the stored long-term [`IdentityKeypair`], or returns `Ok(None)` if not yet initialized.
    fn load_identity(&self) -> Result<Option<IdentityKeypair>, IdentityError>;
    /// Persists the long-term [`IdentityKeypair`].
    fn save_identity(&self, identity: &IdentityKeypair) -> Result<(), IdentityError>;
    /// Loads the stored per-device [`DeviceKeypair`], or returns `Ok(None)` if not yet initialized.
    fn load_device(&self) -> Result<Option<DeviceKeypair>, IdentityError>;
    /// Persists the per-device [`DeviceKeypair`].
    fn save_device(&self, device: &DeviceKeypair) -> Result<(), IdentityError>;
}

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

/// Selected storage backend and human-readable security posture label.
pub enum OpenedKeyStore {
    /// OS native credential store (`Keychain` / `Credential Manager` / `Secret Service`).
    Keyring(OsKeyringStore),
    /// Headless passphrase-encrypted `age` keyfile (`0600`).
    AgeFile(AgeFileKeyStore),
}

impl fmt::Debug for OpenedKeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Keyring(s) => f.debug_tuple("Keyring").field(s).finish(),
            Self::AgeFile(s) => f.debug_tuple("AgeFile").field(s).finish(),
        }
    }
}

impl KeyStorage for OpenedKeyStore {
    fn load_identity(&self) -> Result<Option<IdentityKeypair>, IdentityError> {
        match self {
            Self::Keyring(s) => s.load_identity(),
            Self::AgeFile(s) => s.load_identity(),
        }
    }

    fn save_identity(&self, identity: &IdentityKeypair) -> Result<(), IdentityError> {
        match self {
            Self::Keyring(s) => s.save_identity(identity),
            Self::AgeFile(s) => s.save_identity(identity),
        }
    }

    fn load_device(&self) -> Result<Option<DeviceKeypair>, IdentityError> {
        match self {
            Self::Keyring(s) => s.load_device(),
            Self::AgeFile(s) => s.load_device(),
        }
    }

    fn save_device(&self, device: &DeviceKeypair) -> Result<(), IdentityError> {
        match self {
            Self::Keyring(s) => s.save_device(device),
            Self::AgeFile(s) => s.save_device(device),
        }
    }
}

/// Marks a data directory whose keys live in the OS keyring.
const KEYRING_MARKER_FILENAME: &str = "identity.keyring";

/// Resolves key storage according to ADR 0007 (OS keyring first, `age` keyfile fallback,
/// fail fast when locked/headless without passphrase `G11`–`G12`).
pub fn open_key_storage(
    data_dir: &Path,
    passphrase: Option<&str>,
    prefer_keyring: bool,
    allow_ephemeral_dev_passphrase: bool,
) -> Result<OpenedKeyStore, IdentityError> {
    let keyfile_path = data_dir.join(IDENTITY_FILENAME);
    if keyfile_path.exists() {
        check_keyfile_permissions(&keyfile_path)?;
        let pass = resolve_passphrase(data_dir, passphrase, allow_ephemeral_dev_passphrase)?;
        return Ok(OpenedKeyStore::AgeFile(AgeFileKeyStore::new(
            keyfile_path,
            pass,
        )?));
    }

    if prefer_keyring {
        let ns = blake3::hash(data_dir.to_string_lossy().as_bytes())
            .to_hex()
            .chars()
            .take(16)
            .collect::<String>();
        let keyring = OsKeyringStore::new(ns);
        let marker = data_dir.join(KEYRING_MARKER_FILENAME);
        match keyring.probe_available() {
            Ok(()) => {
                fs::create_dir_all(data_dir)?;
                fs::write(&marker, b"identity keys are stored in the OS keyring\n")?;
                return Ok(OpenedKeyStore::Keyring(keyring));
            }
            // Falling back here would silently replace this device's identity.
            Err(err) if marker.exists() => {
                return Err(IdentityError::Keyring(format!(
                    "this identity is stored in the OS keyring, which is unavailable ({err}); \
                     unlock it and retry"
                )));
            }
            Err(_) => {}
        }
    }

    let pass = resolve_passphrase(data_dir, passphrase, allow_ephemeral_dev_passphrase)?;
    Ok(OpenedKeyStore::AgeFile(AgeFileKeyStore::new(
        keyfile_path,
        pass,
    )?))
}

fn resolve_passphrase(
    data_dir: &Path,
    passphrase: Option<&str>,
    allow_ephemeral_dev_passphrase: bool,
) -> Result<String, IdentityError> {
    if let Some(p) = passphrase.filter(|s| !s.is_empty()) {
        return Ok(p.to_owned());
    }
    if allow_ephemeral_dev_passphrase {
        warn!(
            data_dir = %data_dir.display(),
            "OS keyring unavailable; using explicit insecure dev keyfile fallback (ARC_INSECURE_DEV_KEY=1)"
        );
        return Ok(format!("arc-dev-local:{}", data_dir.display()));
    }
    Err(IdentityError::PassphraseRequired)
}

fn open_private_file(path: &Path) -> Result<fs::File, IdentityError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        Ok(OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?)
    }
    #[cfg(not(unix))]
    {
        Ok(OpenOptions::new().write(true).create_new(true).open(path)?)
    }
}

/// Checks Unix `0600` keyfile permissions (`G11`).
pub fn check_keyfile_permissions(path: &Path) -> Result<(), IdentityError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let meta = fs::metadata(path)?;
        let mode = meta.permissions().mode();
        if mode & 0o077 != 0 {
            return Err(IdentityError::InsecureKeyPermissions {
                path: path.display().to_string(),
            });
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}
