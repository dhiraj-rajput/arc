//! Single-instance daemon lock (`F06`) using Rust stdlib `std::fs::File::try_lock()`.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::error::IpcError;

/// Exclusive single-instance daemon file lock (`F06`).
///
/// The OS automatically releases the lock on process exit or crash, preventing stale-PID lockouts.
#[derive(Debug)]
pub struct InstanceLock {
    file: File,
    path: PathBuf,
}

impl InstanceLock {
    /// Attempts to acquire an exclusive non-blocking lock on `lock_path`.
    ///
    /// Returns [`IpcError::AlreadyRunning`] if another live process currently holds the lock.
    pub fn acquire(lock_path: &Path) -> Result<Self, IpcError> {
        if let Some(parent) = lock_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
            #[cfg(unix)]
            tighten_owned_parent_dir(parent)?;
        }

        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }

        match file.try_lock() {
            Ok(()) => {
                // Record current PID for human diagnostics only; liveness relies on the OS lock.
                file.set_len(0)?;
                file.seek(SeekFrom::Start(0))?;
                let _ = writeln!(file, "{}", std::process::id());
                file.flush()?;
                Ok(Self {
                    file,
                    path: lock_path.to_path_buf(),
                })
            }
            Err(TryLockError::WouldBlock) => Err(IpcError::AlreadyRunning {
                path: lock_path.to_path_buf(),
            }),
            Err(TryLockError::Error(io_err)) => Err(IpcError::Io(io_err)),
        }
    }

    /// Returns the filesystem path of this lock file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(unix)]
fn tighten_owned_parent_dir(parent: &Path) -> Result<(), IpcError> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let meta = fs::symlink_metadata(parent)?;
    let my_uid = crate::platform_ipc::current_unix_uid()?;
    // Never blindly chmod symlinks or shared parent directories owned by another user (e.g. /tmp).
    if !meta.file_type().is_symlink() && meta.is_dir() && meta.uid() == my_uid {
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        #[allow(clippy::incompatible_msrv)]
        let _ = self.file.unlock();
    }
}
