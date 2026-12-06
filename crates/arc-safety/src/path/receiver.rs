//! Crash-safe atomic receiver file writer.

use super::{File, OpenOptions, Path, PathBuf, SafetyError, Write, fs, io, resolve_collision};
use crate::space::is_dir_read_only;

/// Crash-safe, hash-verified receiver file writer using `.arc-tmp/<hex>.partial`.
#[derive(Debug)]
pub struct AtomicReceiverFile {
    temp_path: PathBuf,
    final_path: PathBuf,
    file: Option<File>,
    hasher: blake3::Hasher,
    expected_hash: [u8; 32],
    expected_size: u64,
    bytes_written: u64,
}

impl AtomicReceiverFile {
    /// Opens a staging `.partial` file in `.arc-tmp` on the same volume as `dest_path`.
    ///
    /// Checks that the destination directory is writable (`C07`), invokes `space_check`
    /// to verify `expected_size` fits (`C08`), and refuses symlinks (`C18`).
    pub fn create(
        dest_path: &Path,
        expected_size: u64,
        expected_hash: [u8; 32],
        space_check: impl FnOnce(&Path) -> Result<u64, SafetyError>,
    ) -> Result<Self, SafetyError> {
        if dest_path.as_os_str().is_empty() {
            return Err(SafetyError::InvalidPath(
                "destination path is empty".to_owned(),
            ));
        }

        let dest_dir = match dest_path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };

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

        let available = space_check(dest_dir)?;
        if available < expected_size {
            return Err(SafetyError::InsufficientSpace {
                required: expected_size,
                available,
            });
        }

        // Refuse if destination already has a symlink planted there (C18).
        if let Ok(dest_meta) = fs::symlink_metadata(dest_path)
            && dest_meta.file_type().is_symlink()
        {
            return Err(SafetyError::SymlinkAtDestination {
                path: dest_path.to_path_buf(),
            });
        }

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
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&tmp_dir).map_err(|err| map_dir_err(err, dest_dir))?;
            }
            Err(e) => return Err(map_dir_err(e, dest_dir)),
        }

        let hex = blake3::Hash::from(expected_hash).to_hex();
        let temp_path = tmp_dir.join(format!("{hex}.partial"));

        if let Ok(meta) = fs::symlink_metadata(&temp_path) {
            if meta.file_type().is_symlink() {
                return Err(SafetyError::SymlinkAtDestination { path: temp_path });
            }
            fs::remove_file(&temp_path).map_err(|e| map_dir_err(e, dest_dir))?;
        }

        // `create_new(true)` uses O_CREAT | O_EXCL / CREATE_NEW so symlinks are never followed.
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|e| map_dir_err(e, dest_dir))?;

        apply_safe_permissions(&file)?;

        Ok(Self {
            temp_path,
            final_path: dest_path.to_path_buf(),
            file: Some(file),
            hasher: blake3::Hasher::new(),
            expected_hash,
            expected_size,
            bytes_written: 0,
        })
    }

    /// Writes a chunk to the staging file and updates the streaming BLAKE3 hasher.
    pub fn write_chunk(&mut self, data: &[u8]) -> Result<(), SafetyError> {
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| SafetyError::InvalidPath("staging file already closed".to_owned()))?;
        file.write_all(data)?;
        self.hasher.update(data);
        let added = u64::try_from(data.len()).unwrap_or(u64::MAX);
        self.bytes_written = self.bytes_written.saturating_add(added);
        Ok(())
    }

    /// Returns total bytes written so far.
    #[must_use]
    pub const fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    /// Returns the path of the `.partial` staging file.
    #[must_use]
    pub fn temp_path(&self) -> &Path {
        &self.temp_path
    }

    /// Returns the intended final destination path.
    #[must_use]
    pub fn final_path(&self) -> &Path {
        &self.final_path
    }

    /// Flushes, verifies byte count and BLAKE3 digest, strips executable bits,
    /// checks destination against symlinks, and atomically publishes via `rename`.
    pub fn commit(mut self) -> Result<PathBuf, SafetyError> {
        self.verify_staged()?;
        fs::rename(&self.temp_path, &self.final_path)?;
        Ok(self.final_path.clone())
    }

    /// Like [`Self::commit`], but never replaces an existing file: if the destination is
    /// taken, publishes under the first free numbered variant of `wanted` instead.
    pub fn commit_keep_both(mut self, wanted: &Path) -> Result<PathBuf, SafetyError> {
        self.verify_staged()?;
        let mut candidate = self.final_path.clone();
        loop {
            // `hard_link` fails when the target exists, which makes claiming a name atomic.
            match fs::hard_link(&self.temp_path, &candidate) {
                Ok(()) => {
                    fs::remove_file(&self.temp_path)?;
                    return Ok(candidate);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                // Filesystems without hard links (FAT, some network shares).
                Err(_) if !candidate.exists() => {
                    fs::rename(&self.temp_path, &candidate)?;
                    return Ok(candidate);
                }
                Err(_) => {}
            }
            candidate = resolve_collision(Path::exists, wanted);
        }
    }

    /// Closes the staging file after checking size, digest and symlink safety.
    fn verify_staged(&mut self) -> Result<(), SafetyError> {
        let mut file = self
            .file
            .take()
            .ok_or_else(|| SafetyError::InvalidPath("staging file already closed".to_owned()))?;

        file.flush()?;
        file.sync_all()?;

        if self.bytes_written != self.expected_size {
            drop(file);
            let _ = fs::remove_file(&self.temp_path);
            return Err(SafetyError::SizeMismatch {
                expected: self.expected_size,
                actual: self.bytes_written,
            });
        }

        let actual_hash = *self.hasher.finalize().as_bytes();
        if actual_hash != self.expected_hash {
            drop(file);
            let _ = fs::remove_file(&self.temp_path);
            return Err(SafetyError::HashMismatch {
                expected: self.expected_hash,
                actual: actual_hash,
            });
        }

        apply_safe_permissions(&file)?;
        drop(file);

        // Re-verify neither destination nor temp file became a symlink before rename (C18).
        if let Ok(dest_meta) = fs::symlink_metadata(&self.final_path)
            && dest_meta.file_type().is_symlink()
        {
            let _ = fs::remove_file(&self.temp_path);
            return Err(SafetyError::SymlinkAtDestination {
                path: self.final_path.clone(),
            });
        }

        let temp_meta = fs::symlink_metadata(&self.temp_path)?;
        if temp_meta.file_type().is_symlink() || !temp_meta.is_file() {
            return Err(SafetyError::SymlinkAtDestination {
                path: self.temp_path.clone(),
            });
        }

        Ok(())
    }
}

impl Write for AtomicReceiverFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("staging file already closed"))?;
        let n = file.write(buf)?;
        if let Some(written) = buf.get(..n) {
            self.hasher.update(written);
        }
        let added = u64::try_from(n).unwrap_or(u64::MAX);
        self.bytes_written = self.bytes_written.saturating_add(added);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("staging file already closed"))?;
        file.flush()
    }
}

impl Drop for AtomicReceiverFile {
    fn drop(&mut self) {
        if self.file.take().is_some() {
            let _ = fs::remove_file(&self.temp_path);
        }
    }
}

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

pub(crate) fn map_dir_err(err: io::Error, dir: &Path) -> SafetyError {
    if err.kind() == io::ErrorKind::PermissionDenied {
        SafetyError::DestinationReadOnly {
            path: dir.to_path_buf(),
        }
    } else {
        SafetyError::Io(err)
    }
}
