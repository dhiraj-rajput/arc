//! Sender-side directory scanning with symlink, special-file, permission, and `.arcignore` handling.

mod guard;
mod ignore_stack;
mod walker;

use std::io;
use std::path::{Path, PathBuf};

use super::{ScannedFile, check_path_limits};
use crate::error::SafetyError;

use guard::is_root_or_home;
use walker::{scan_directory_tree, scan_single_root_file, stat_entry};

/// Configuration options for [`scan_sender_path_with_opts`].
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanOptions {
    /// Follow directory and file symlinks while guarding against cycles (`B07`).
    pub follow_symlinks: bool,
    /// Fail immediately on unreadable files or directories instead of skipping (`B10`).
    pub strict_permissions: bool,
    /// Maximum allowed directory nesting depth (`B21`).
    pub max_depth: usize,
    /// Apply `.arcignore` gitignore-style exclusion rules (`B22`).
    pub respect_arcignore: bool,
    /// Allow sharing `/` or `$HOME` without raising [`SafetyError::RootOrHomeConfirmationRequired`] (`B23`).
    pub allow_root_or_home: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            follow_symlinks: false,
            strict_permissions: false,
            max_depth: 500,
            respect_arcignore: true,
            allow_root_or_home: false,
        }
    }
}

/// Entry skipped during sender scanning along with a human-readable reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    /// Path that was skipped.
    pub path: PathBuf,
    /// Explanation for why the entry was omitted.
    pub reason: String,
}

/// Output of [`scan_sender_path_with_opts`], containing kept entries and skipped diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanReport {
    /// Regular files and empty directories included in the transfer selection.
    pub files: Vec<ScannedFile>,
    /// Symlinks, special files, ignored paths, or unreadable entries omitted from selection.
    pub skipped: Vec<SkippedEntry>,
}

/// Scans a sender file or directory tree without following symlinks or opening special files.
///
/// Delegates to [`scan_sender_path_with_opts`] with legacy defaults (no `.arcignore`,
/// no root/`$HOME` block, no depth cap, symlinks and special files skipped).
pub fn scan_sender_path(root: &Path) -> Result<Vec<ScannedFile>, SafetyError> {
    let opts = ScanOptions {
        follow_symlinks: false,
        strict_permissions: false,
        max_depth: usize::MAX,
        respect_arcignore: false,
        allow_root_or_home: true,
    };
    scan_sender_path_with_opts(root, &opts).map(|report| report.files)
}

/// Scans a sender file or directory tree with configurable symlink, permission, depth,
/// `.arcignore`, and root/`$HOME` safety policies (`B07`, `B10`, `B21`–`B23`).
pub fn scan_sender_path_with_opts(
    root: &Path,
    opts: &ScanOptions,
) -> Result<ScanReport, SafetyError> {
    if !opts.allow_root_or_home && is_root_or_home(root) {
        return Err(SafetyError::RootOrHomeConfirmationRequired {
            path: root.to_path_buf(),
        });
    }

    check_path_limits(root)?;

    let root_meta = match stat_entry(root, opts.follow_symlinks) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SafetyError::PathNotFound {
                path: root.to_path_buf(),
            });
        }
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            return Err(SafetyError::PermissionDenied {
                path: root.to_path_buf(),
            });
        }
        Err(err) => return Err(SafetyError::Io(err)),
    };

    let ft = root_meta.file_type();
    if ft.is_symlink() {
        return Err(SafetyError::EmptySelection);
    }
    if ft.is_file() {
        return scan_single_root_file(root, &root_meta);
    }
    if !ft.is_dir() {
        return Err(SafetyError::EmptySelection);
    }

    scan_directory_tree(root, &root_meta, opts)
}
