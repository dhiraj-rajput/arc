//! Where identity and device keys are kept.

mod age_file;
mod files;
#[cfg(any(test, feature = "test-util"))]
mod memory;
mod os_keyring;

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use tracing::warn;

use crate::error::IdentityError;
use crate::keys::{DeviceKeypair, IdentityKeypair};

pub use age_file::AgeFileKeyStore;
pub use files::check_keyfile_permissions;
use files::open_private_file;
#[cfg(any(test, feature = "test-util"))]
pub use memory::MemoryKeyStore;
pub use os_keyring::OsKeyringStore;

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

    let marker = data_dir.join(KEYRING_MARKER_FILENAME);
    if prefer_keyring {
        let ns = keyring_namespace(data_dir);
        let keyring = OsKeyringStore::new(ns);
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
    } else if marker.exists() {
        return Err(IdentityError::Keyring(
            "this identity is stored in the OS keyring (identity.keyring marker present), \
             but keyring storage was disabled"
                .to_owned(),
        ));
    }

    let pass = resolve_passphrase(data_dir, passphrase, allow_ephemeral_dev_passphrase)?;
    Ok(OpenedKeyStore::AgeFile(AgeFileKeyStore::new(
        keyfile_path,
        pass,
    )?))
}

fn keyring_namespace(data_dir: &Path) -> String {
    let canonical = canonicalize_best_effort(data_dir);
    let raw = canonical.to_string_lossy();
    #[cfg(windows)]
    let normalized = raw.to_ascii_lowercase();
    #[cfg(not(windows))]
    let normalized = raw;
    blake3::hash(normalized.as_bytes())
        .to_hex()
        .chars()
        .take(16)
        .collect()
}

fn canonicalize_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(canon_parent) = fs::canonicalize(parent)
    {
        return canon_parent.join(name);
    }
    path.to_path_buf()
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
