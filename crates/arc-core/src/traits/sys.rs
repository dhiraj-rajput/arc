//! Clock and filesystem abstractions with standard OS adapters.

use std::fs;
use std::path::Path;

use arc_safety::{ScanOptions, ScannedFile, is_dir_read_only, scan_sender_path_with_opts};

use crate::error::CoreError;

/// Deterministic clock abstraction returning Unix epoch seconds (`u64`).
pub trait Clock: Send + Sync {
    /// Returns the current timestamp in seconds since the Unix epoch.
    fn now_unix(&self) -> u64;
}

/// System wall-clock implementation backed by [`std::time::SystemTime`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
}

/// Filesystem abstraction for sender scanning and destination checks.
pub trait Fs: Send + Sync {
    /// Scans a sender file or directory tree safely (no symlinks/FIFOs).
    fn scan_path(&self, path: &Path) -> Result<Vec<ScannedFile>, CoreError>;

    /// Returns available writable bytes on the volume containing `dir`.
    fn available_space(&self, dir: &Path) -> Result<u64, CoreError>;

    /// Creates `dir` and any missing parent directories.
    fn create_dir_all(&self, dir: &Path) -> Result<(), CoreError>;

    /// Returns `true` if `path` exists.
    fn exists(&self, path: &Path) -> bool;
}

/// Real OS filesystem adapter. Scanning applies `.arcignore` and refuses `/` and `$HOME`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealFs;

impl Fs for RealFs {
    fn scan_path(&self, path: &Path) -> Result<Vec<ScannedFile>, CoreError> {
        let options = ScanOptions {
            // A file that cannot be read fails the send instead of silently going missing.
            strict_permissions: true,
            ..ScanOptions::default()
        };
        Ok(scan_sender_path_with_opts(path, &options)?.files)
    }

    fn available_space(&self, dir: &Path) -> Result<u64, CoreError> {
        if let Ok(meta) = fs::metadata(dir)
            && is_dir_read_only(&meta)
        {
            return Err(CoreError::Safety(
                arc_safety::SafetyError::DestinationReadOnly {
                    path: dir.to_path_buf(),
                },
            ));
        }
        Ok(arc_safety::available_space(dir)?)
    }

    fn create_dir_all(&self, dir: &Path) -> Result<(), CoreError> {
        fs::create_dir_all(dir).map_err(arc_safety::SafetyError::from)?;
        Ok(())
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
}
