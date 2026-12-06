//! Cross-OS path sanitization, sender filesystem scanning, and atomic receiver file publishing.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization;

mod receiver;
mod sanitize;
mod scan;

pub use receiver::AtomicReceiverFile;
pub(crate) use receiver::{apply_safe_permissions, map_dir_err};
pub use sanitize::{resolve_collision, sanitize_component, sanitize_rel_path};
pub use scan::{
    ScanOptions, ScanReport, SkippedEntry, scan_sender_path, scan_sender_path_with_opts,
};

use crate::error::SafetyError;
use crate::ignore::ArcIgnore;

/// Maximum total path byte length enforced during sender scans (`B19`).
pub const MAX_PATH_BYTES: usize = 4096;

/// Maximum single path component byte length enforced during sender scans (`B19`).
pub const MAX_COMPONENT_BYTES: usize = 255;

/// Metadata for a regular file or empty directory discovered by [`scan_sender_path`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedFile {
    /// Path relative to the shared root (or single-file name when sharing one file).
    pub rel_path: PathBuf,
    /// Absolute or root-joined path on the sender's filesystem.
    pub abs_path: PathBuf,
    /// Apparent byte size (`0` for empty files and directory entries).
    pub size: u64,
    /// `true` when representing an empty directory preserved in the manifest (`B03`).
    pub is_dir: bool,
}

fn check_path_limits(path: &Path) -> Result<(), SafetyError> {
    let len = path.as_os_str().len();
    if len > MAX_PATH_BYTES {
        return Err(SafetyError::PathTooLong {
            path: path.to_path_buf(),
            len,
            max: MAX_PATH_BYTES,
        });
    }
    Ok(())
}

fn check_component_limit(full_path: &Path, name: &std::ffi::OsStr) -> Result<(), SafetyError> {
    let len = name.len();
    if len > MAX_COMPONENT_BYTES {
        return Err(SafetyError::PathTooLong {
            path: full_path.to_path_buf(),
            len,
            max: MAX_COMPONENT_BYTES,
        });
    }
    Ok(())
}

fn append_byte_escapes(out: &mut String, ch: char) {
    let mut buf = [0u8; 4];
    for byte in ch.encode_utf8(&mut buf).as_bytes() {
        let _ = write!(out, "_{byte:02X}");
    }
}

const fn is_windows_illegal_char(ch: char) -> bool {
    matches!(
        ch,
        ':' | '?' | '*' | '|' | '<' | '>' | '"' | '/' | '\\' | '\x00'..='\x1f' | '\x7f'
    )
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}
