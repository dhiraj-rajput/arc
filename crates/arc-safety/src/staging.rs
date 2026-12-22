//! Shared staging-directory, symlink-safety, and permission helpers for receiver writes.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::SafetyError;
use crate::space::is_dir_read_only;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Returns a process-unique attempt suffix `<pid>-<seq>` for temporary staging files.
pub(crate) fn unique_attempt_suffix() -> String {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    format!("{pid}-{seq}")
}

/// Returns the parent directory of `path`, defaulting to `"."` when `path` has no explicit parent.
pub(crate) fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

/// Validates that `dest_path` is non-empty and its parent exists as a writable directory.
pub(crate) fn validate_dest_dir(dest_path: &Path) -> Result<&Path, SafetyError> {
    if dest_path.as_os_str().is_empty() {
        return Err(SafetyError::InvalidPath(
            "destination path is empty".to_owned(),
        ));
    }

    let dest_dir = parent_dir(dest_path);
    let dir_meta = fs::symlink_metadata(dest_dir).map_err(|e| map_dir_err(e, dest_dir))?;
    if !dir_meta.is_dir() {
        return Err(SafetyError::InvalidPath(format!(
            "destination parent is not a directory: {}",
            dest_dir.display()
        )));
    }
    if is_dir_read_only(&dir_meta) {
        return Err(SafetyError::DestinationReadOnly {
            path: dest_dir.to_path_buf(),
        });
    }
    Ok(dest_dir)
}

/// Ensures `.arc-tmp` exists inside `dest_dir`, is not a symlink, and is writable.
pub(crate) fn ensure_arc_tmp_dir(dest_dir: &Path) -> Result<PathBuf, SafetyError> {
    let tmp_dir = dest_dir.join(".arc-tmp");
    match fs::symlink_metadata(&tmp_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(SafetyError::SymlinkAtDestination { path: tmp_dir });
            }
            if !meta.is_dir() {
                return Err(SafetyError::InvalidPath(format!(
                    ".arc-tmp exists and is not a directory: {}",
                    tmp_dir.display()
                )));
            }
            if is_dir_read_only(&meta) {
                return Err(SafetyError::DestinationReadOnly { path: tmp_dir });
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(&tmp_dir).map_err(|e| map_dir_err(e, dest_dir))?;
        }
        Err(err) => return Err(map_dir_err(err, dest_dir)),
    }
    Ok(tmp_dir)
}

/// Refuses to proceed if `path` currently resolves via `symlink_metadata` to a symlink (`C18`).
pub(crate) fn check_not_symlink(path: &Path) -> Result<(), SafetyError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(SafetyError::SymlinkAtDestination {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

/// Strips executable bits on Unix by setting mode `0o600` (`C22`).
// Only Unix can fail here; the signature stays the same on every platform.
#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
pub(crate) fn apply_safe_permissions(file: &File) -> Result<(), SafetyError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        let _ = file;
    }
    Ok(())
}

/// Maps directory `PermissionDenied` errors to [`SafetyError::DestinationReadOnly`].
pub(crate) fn map_dir_err(err: io::Error, dir: &Path) -> SafetyError {
    if err.kind() == io::ErrorKind::PermissionDenied {
        SafetyError::DestinationReadOnly {
            path: dir.to_path_buf(),
        }
    } else {
        SafetyError::Io(err)
    }
}
