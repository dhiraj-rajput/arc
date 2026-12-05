//! Source file drift detection for hashing, serving, and resume verification (`B11`–`B13`, `D13`).

use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use crate::error::SafetyError;

/// Lightweight metadata snapshot used to detect whether a source file changed or vanished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileFingerprint {
    /// Apparent file length in bytes.
    pub size: u64,
    /// Last-modified timestamp in nanoseconds relative to the Unix epoch.
    pub mtime_ns: i128,
    /// Platform file identity (`dev`/`ino` mix on Unix, `0` fallback on Windows).
    pub inode: u64,
}

/// Captures a [`FileFingerprint`] for `path`, mapping missing files to [`SafetyError::SourceDeleted`].
pub fn snapshot_file(path: &Path) -> Result<FileFingerprint, SafetyError> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SafetyError::SourceDeleted {
                path: path.to_path_buf(),
            });
        }
        Err(err) => return Err(SafetyError::Io(err)),
    };

    Ok(FileFingerprint {
        size: meta.len(),
        mtime_ns: modified_ns(&meta)?,
        inode: file_identity(&meta),
    })
}

/// Verifies that `path` still exists and matches `expected` (`B11`–`B13`, `D13`).
///
/// Returns [`SafetyError::SourceDeleted`] if the file is gone, or
/// [`SafetyError::SourceChanged`] if its size, mtime, or inode drifted.
pub fn verify_unchanged(path: &Path, expected: &FileFingerprint) -> Result<(), SafetyError> {
    let current = snapshot_file(path)?;
    if &current != expected {
        return Err(SafetyError::SourceChanged {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

fn modified_ns(meta: &fs::Metadata) -> Result<i128, SafetyError> {
    let modified = meta.modified()?;
    match modified.duration_since(UNIX_EPOCH) {
        Ok(dur) => Ok(duration_to_ns(dur)),
        Err(err) => Ok(duration_to_ns(err.duration()).saturating_neg()),
    }
}

fn duration_to_ns(dur: Duration) -> i128 {
    i128::from(dur.as_secs())
        .saturating_mul(1_000_000_000)
        .saturating_add(i128::from(dur.subsec_nanos()))
}

fn file_identity(meta: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // Combine device and inode so both same-device replacement and cross-device swaps drift.
        meta.ino() ^ meta.dev().wrapping_mul(0x9E37_79B9_7F4A_7C15)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}
