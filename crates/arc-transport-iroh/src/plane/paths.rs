//! Path sanitization, staging directories and hashing helpers.

use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use arc_safety::{
    MAX_COMPONENT_BYTES, SafetyError, is_dir_read_only, sanitize_component, sanitize_display,
    sanitize_rel_path,
};
use iroh_blobs::Hash;

use super::staging::note_staging_in;
use crate::error::TransportError;

static EXPORT_STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

const MMAP_HASH_THRESHOLD_BYTES: u64 = 64 * 1024;

pub(super) fn hash_regular_file(path: &Path) -> io::Result<[u8; 32]> {
    let meta = fs::symlink_metadata(path)?;
    if meta.len() >= MMAP_HASH_THRESHOLD_BYTES {
        let mut hasher = blake3::Hasher::new();
        if hasher.update_mmap_rayon(path).is_ok() {
            return Ok(*hasher.finalize().as_bytes());
        }
    }
    let file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(file)?;
    Ok(*hasher.finalize().as_bytes())
}

/// Sanitizes an untrusted relative path against traversal, ANSI escapes, bidi controls,
/// and OS-reserved/illegal filename characters (`C01`, `C02`, `C03`, `H10`, `H11`).
pub(crate) fn sanitize_safe_rel_path(raw: &str) -> Result<PathBuf, TransportError> {
    let normalized = sanitize_rel_path(raw)?;
    let mut safe = PathBuf::new();

    for comp in normalized.components() {
        let Component::Normal(os_seg) = comp else {
            return Err(TransportError::Safety(SafetyError::PathTraversal(
                raw.to_owned(),
            )));
        };
        let seg_str = os_seg.to_string_lossy();
        let display_clean = sanitize_display(&seg_str, MAX_COMPONENT_BYTES);
        let component_clean = sanitize_component(&display_clean);
        safe.push(component_clean);
    }

    if safe.as_os_str().is_empty() {
        return Err(TransportError::Safety(SafetyError::InvalidPath(
            "sanitized relative path is empty".to_owned(),
        )));
    }
    Ok(safe)
}

pub(super) fn ensure_safe_dir_tree(root: &Path, target: &Path) -> Result<(), TransportError> {
    let rel = target.strip_prefix(root).map_err(|_| {
        TransportError::Safety(SafetyError::PathTraversal(target.display().to_string()))
    })?;
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
                        path: cur,
                    }));
                }
                if !meta.is_dir() {
                    return Err(TransportError::Safety(SafetyError::InvalidPath(format!(
                        "expected directory at {}",
                        cur.display()
                    ))));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if let Err(create_err) = fs::create_dir(&cur)
                    && create_err.kind() != io::ErrorKind::AlreadyExists
                {
                    return Err(TransportError::Io(create_err));
                }
            }
            Err(e) => return Err(TransportError::Io(e)),
        }
    }
    Ok(())
}

pub(super) fn prepare_export_staging_path(
    abs_out_dir: &Path,
    hash: Hash,
) -> Result<PathBuf, TransportError> {
    note_staging_in(abs_out_dir);
    let tmp_dir = abs_out_dir.join(".arc-tmp");
    match fs::symlink_metadata(&tmp_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
                    path: tmp_dir,
                }));
            }
            if !meta.is_dir() {
                return Err(TransportError::Safety(SafetyError::InvalidPath(format!(
                    ".arc-tmp is not a directory: {}",
                    tmp_dir.display()
                ))));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Err(create_err) = fs::create_dir(&tmp_dir)
                && create_err.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(TransportError::Io(create_err));
            }
        }
        Err(e) => return Err(TransportError::Io(e)),
    }

    let seq = EXPORT_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_path = tmp_dir.join(format!("{}-{seq}.export", hash.to_hex()));
    if let Ok(meta) = fs::symlink_metadata(&stage_path) {
        if meta.file_type().is_symlink() {
            return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
                path: stage_path,
            }));
        }
        fs::remove_file(&stage_path)?;
    }
    Ok(stage_path)
}

pub(super) fn ensure_abs_dir(dir: &Path) -> Result<PathBuf, TransportError> {
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() {
        return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
            path: dir.to_path_buf(),
        }));
    }
    if !meta.is_dir() {
        return Err(TransportError::InvalidPath {
            path: dir.to_path_buf(),
            reason: "output path is not a directory".to_owned(),
        });
    }
    if is_dir_read_only(&meta) {
        return Err(TransportError::Safety(SafetyError::DestinationReadOnly {
            path: dir.to_path_buf(),
        }));
    }
    resolve_abs_path(dir)
}

pub(super) fn resolve_abs_path(path: &Path) -> Result<PathBuf, TransportError> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let cwd = std::env::current_dir()?;
    Ok(cwd.join(path))
}

pub(super) fn check_writable_space(dir: &Path) -> Result<u64, SafetyError> {
    let meta = fs::symlink_metadata(dir)?;
    if is_dir_read_only(&meta) {
        return Err(SafetyError::DestinationReadOnly {
            path: dir.to_path_buf(),
        });
    }
    arc_safety::available_space(dir)
}

pub(super) fn rel_path_to_unix_string(rel: &Path) -> String {
    let mut parts = Vec::new();
    for comp in rel.components() {
        if let Component::Normal(s) = comp {
            parts.push(s.to_string_lossy().into_owned());
        }
    }
    parts.join("/")
}
