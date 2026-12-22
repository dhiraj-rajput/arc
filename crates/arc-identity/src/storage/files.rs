//! Owner-only key files.
//!
//! On Unix, keyfiles are created with mode `0600` (`O_CREAT | O_EXCL`) and verified to have no
//! group/other permission bits (`mode & 0o077 == 0`). On Windows, `arc-identity` enforces
//! `#![forbid(unsafe_code)]`, so keyfiles rely on the user's private profile directory ACLs
//! plus `age::scrypt` encryption at rest.

use std::fs::{self, OpenOptions};
use std::path::Path;

use crate::error::IdentityError;

pub(super) fn open_private_file(path: &Path) -> Result<fs::File, IdentityError> {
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
///
/// On non-Unix platforms, file protection relies on OS user-profile ACLs and `age` encryption.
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
