//! Crash-safe, hash-verified resumable receiver file backed by `.arc-tmp/<64-hex>.partial`.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use super::fs_caps::{check_fat32_limit, map_disk_io_err, preallocate_file};
use super::offset_io::hash_file_at_offsets;
use super::publish::atomic_rename_or_copy;
use crate::error::SafetyError;
use crate::staging::{
    apply_safe_permissions, check_not_symlink, ensure_arc_tmp_dir, map_dir_err, validate_dest_dir,
};

/// Crash-safe, hash-verified resumable receiver file backed by `.arc-tmp/<hex>.partial`.
///
/// Unlike [`crate::AtomicReceiverFile`], dropping an uncommitted [`ResumableReceiverFile`]
/// preserves the `.partial` file on disk so interrupted transfers can resume (`C09`–`C11`).
#[derive(Debug)]
pub struct ResumableReceiverFile {
    temp_path: PathBuf,
    final_path: PathBuf,
    file: File,
    expected_hash: [u8; 32],
    expected_size: u64,
}

impl ResumableReceiverFile {
    /// Opens an existing `.arc-tmp/<hex>.partial` file to resume, or creates and preallocates
    /// a new one on the same volume as `dest_path` (`C08`–`C11`, `C15`, `C18`).
    ///
    /// Subtracts the existing `.partial` file length before checking free space so resuming
    /// on a nearly-full volume succeeds. Unrelated `.partial` files in `.arc-tmp` are untouched.
    pub fn open_or_create(
        dest_path: &Path,
        expected_size: u64,
        expected_hash: [u8; 32],
        space_check: impl FnOnce(&Path) -> Result<u64, SafetyError>,
    ) -> Result<Self, SafetyError> {
        let dest_dir = validate_dest_dir(dest_path)?;
        check_fat32_limit(dest_dir, expected_size)?;
        check_not_symlink(dest_path)?;

        let tmp_dir = ensure_arc_tmp_dir(dest_dir)?;
        let hex = blake3::Hash::from(expected_hash).to_hex();
        let temp_path = tmp_dir.join(format!("{hex}.partial"));

        let existing_meta = match fs::symlink_metadata(&temp_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(SafetyError::SymlinkAtDestination { path: temp_path });
                }
                Some(meta)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(map_dir_err(err, dest_dir)),
        };

        let existing_len = existing_meta.as_ref().map_or(0, fs::Metadata::len);
        let needed = expected_size.saturating_sub(existing_len);
        let available = space_check(dest_dir)?;
        if available < needed {
            return Err(SafetyError::InsufficientSpace {
                required: needed,
                available,
            });
        }

        let file = if let Some(meta) = existing_meta {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&temp_path)
                .map_err(|e| map_dir_err(e, dest_dir))?;
            if meta.len() < expected_size {
                preallocate_file(&file, expected_size)?;
            } else if meta.len() > expected_size {
                file.set_len(expected_size).map_err(map_disk_io_err)?;
            }
            file
        } else {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&temp_path)
                .map_err(|e| map_dir_err(e, dest_dir))?;
            apply_safe_permissions(&file)?;
            preallocate_file(&file, expected_size)?;
            file
        };

        Ok(Self {
            temp_path,
            final_path: dest_path.to_path_buf(),
            file,
            expected_hash,
            expected_size,
        })
    }

    /// Returns the `.partial` staging file path.
    #[must_use]
    pub fn temp_path(&self) -> &Path {
        &self.temp_path
    }

    /// Returns the intended final destination path.
    #[must_use]
    pub fn final_path(&self) -> &Path {
        &self.final_path
    }

    /// Returns the expected final byte size.
    #[must_use]
    pub const fn expected_size(&self) -> u64 {
        self.expected_size
    }

    /// Returns the expected whole-file BLAKE3 digest.
    #[must_use]
    pub const fn expected_hash(&self) -> &[u8; 32] {
        &self.expected_hash
    }

    /// Flushes file contents and metadata to stable storage without committing.
    pub fn sync_all(&self) -> Result<(), SafetyError> {
        self.file.sync_all().map_err(map_disk_io_err)
    }

    /// Verifies the full partial file's size and BLAKE3 digest, syncs file and parent directory,
    /// strips executable bits, and atomically publishes to `final_path` (`C12`, `C18`, `C22`).
    pub fn commit(self) -> Result<PathBuf, SafetyError> {
        let actual_len = self.file.metadata()?.len();
        if actual_len != self.expected_size {
            return Err(SafetyError::SizeMismatch {
                expected: self.expected_size,
                actual: actual_len,
            });
        }

        let actual_hash = hash_file_at_offsets(&self.file, self.expected_size)?;
        if actual_hash != self.expected_hash {
            return Err(SafetyError::HashMismatch {
                expected: self.expected_hash,
                actual: actual_hash,
            });
        }

        apply_safe_permissions(&self.file)?;
        self.file.sync_all().map_err(map_disk_io_err)?;
        drop(self.file);

        check_not_symlink(&self.final_path)?;
        let temp_meta = fs::symlink_metadata(&self.temp_path)?;
        if temp_meta.file_type().is_symlink() || !temp_meta.is_file() {
            return Err(SafetyError::SymlinkAtDestination {
                path: self.temp_path,
            });
        }

        atomic_rename_or_copy(&self.temp_path, &self.final_path)?;
        Ok(self.final_path)
    }

    /// Discards the staging `.partial` file explicitly.
    pub fn abort(self) -> Result<(), SafetyError> {
        drop(self.file);
        match fs::remove_file(&self.temp_path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(SafetyError::Io(err)),
        }
    }
}
