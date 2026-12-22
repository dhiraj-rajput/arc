//! Crash-safe atomic receiver file writer.

use super::{File, OpenOptions, Path, PathBuf, SafetyError, Write, fs, io, resolve_collision};
use crate::staging::{
    apply_safe_permissions, check_not_symlink, ensure_arc_tmp_dir, map_dir_err,
    unique_attempt_suffix, validate_dest_dir,
};

/// Crash-safe, hash-verified receiver file writer using `.arc-tmp/<hex>-<attempt>.partial`.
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
    /// Opens a unique staging `.partial` file in `.arc-tmp` on the same volume as `dest_path`.
    ///
    /// Checks that the destination directory is writable (`C07`), invokes `space_check`
    /// to verify `expected_size` fits (`C08`), and refuses symlinks (`C18`).
    pub fn create(
        dest_path: &Path,
        expected_size: u64,
        expected_hash: [u8; 32],
        space_check: impl FnOnce(&Path) -> Result<u64, SafetyError>,
    ) -> Result<Self, SafetyError> {
        let dest_dir = validate_dest_dir(dest_path)?;

        let available = space_check(dest_dir)?;
        if available < expected_size {
            return Err(SafetyError::InsufficientSpace {
                required: expected_size,
                available,
            });
        }

        // Refuse if destination already has a symlink planted there (C18).
        check_not_symlink(dest_path)?;

        let tmp_dir = ensure_arc_tmp_dir(dest_dir)?;
        let hex = blake3::Hash::from(expected_hash).to_hex();
        let suffix = unique_attempt_suffix();
        let temp_path = tmp_dir.join(format!("{hex}-{suffix}.partial"));

        check_not_symlink(&temp_path)?;

        // `create_new(true)` uses O_CREAT | O_EXCL / CREATE_NEW so symlinks are never followed
        // and concurrent writes of the same hash never clobber each other.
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
            if let Err(err) = check_not_symlink(&candidate) {
                let _ = fs::remove_file(&self.temp_path);
                return Err(err);
            }

            // `hard_link` fails when the target exists, which makes claiming a name atomic.
            match fs::hard_link(&self.temp_path, &candidate) {
                Ok(()) => {
                    fs::remove_file(&self.temp_path)?;
                    return Ok(candidate);
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    if let Err(sym_err) = check_not_symlink(&candidate) {
                        let _ = fs::remove_file(&self.temp_path);
                        return Err(sym_err);
                    }
                }
                Err(err) if is_hard_link_unsupported(&err) => {
                    if fs::symlink_metadata(&candidate).is_err() {
                        fs::rename(&self.temp_path, &candidate)?;
                        return Ok(candidate);
                    }
                    if let Err(sym_err) = check_not_symlink(&candidate) {
                        let _ = fs::remove_file(&self.temp_path);
                        return Err(sym_err);
                    }
                }
                Err(err) => {
                    let _ = fs::remove_file(&self.temp_path);
                    return Err(SafetyError::Io(err));
                }
            }

            let next = resolve_collision(|p| fs::symlink_metadata(p).is_ok(), wanted);
            if next == candidate {
                let _ = fs::remove_file(&self.temp_path);
                return Err(SafetyError::Io(io::Error::from(
                    io::ErrorKind::AlreadyExists,
                )));
            }
            candidate = next;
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

        // Re-verify neither destination nor temp file became a symlink before publish (C18).
        if let Err(err) = check_not_symlink(&self.final_path) {
            let _ = fs::remove_file(&self.temp_path);
            return Err(err);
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

fn is_hard_link_unsupported(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::Unsupported {
        return true;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        if let Some(errno) = rustix::io::Errno::from_io_error(err)
            && (errno == rustix::io::Errno::OPNOTSUPP
                || errno == rustix::io::Errno::NOSYS
                || errno == rustix::io::Errno::NOTSUP
                || errno == rustix::io::Errno::MLINK)
        {
            return true;
        }
    }
    #[cfg(windows)]
    {
        if matches!(err.raw_os_error(), Some(1 | 50)) {
            return true;
        }
    }
    false
}
