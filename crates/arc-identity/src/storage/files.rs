//! Owner-only key files.

use crate::error::IdentityError;
use std::fs::{self, OpenOptions};
use std::path::Path;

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
