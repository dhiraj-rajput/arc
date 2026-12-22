//! Publishing verified exported blobs directly into the destination directory without
//! a redundant third full-file disk copy (eliminating 3x write amplification).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use arc_safety::{SafetyError, atomic_rename_or_copy, check_fat32_limit, resolve_collision};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use super::paths::{check_writable_space, ensure_safe_dir_tree};
use super::staging::note_staging_in;
use crate::error::TransportError;

type ContentKey = (PathBuf, [u8; 32]);

static CONTENT_LOCKS: LazyLock<Mutex<HashMap<ContentKey, Weak<AsyncMutex<()>>>>> =
    LazyLock::new(Mutex::default);

/// Serializes transfers writing the same content into the same directory, because their
/// staging and `.partial` files are named after the content hash.
pub(super) async fn lock_content(out_dir: &Path, hash: [u8; 32]) -> OwnedMutexGuard<()> {
    let lock = {
        let mut locks = CONTENT_LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
        locks.retain(|_, weak| weak.strong_count() > 0);
        let key = (out_dir.to_path_buf(), hash);
        locks.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
            let fresh = Arc::new(AsyncMutex::new(()));
            locks.insert(key, Arc::downgrade(&fresh));
            fresh
        })
    };
    lock.lock_owned().await
}

/// Verifies `stage_path` directly in place (size, BLAKE3 digest, `0600` mode, `fsync`) and
/// atomically publishes it to `abs_out_dir/safe_rel` via `hard_link` + `unlink` (zero extra copy
/// on the same filesystem, falling back to `atomic_rename_or_copy` only cross-device or on
/// filesystems lacking hard links). Existing files are never overwritten (`keep-both`).
pub(super) async fn publish_staged_file(
    stage_path: &Path,
    abs_out_dir: &Path,
    safe_rel: &Path,
    expected_size: u64,
    expected_hash: [u8; 32],
) -> Result<PathBuf, TransportError> {
    let stage = stage_path.to_path_buf();
    let out_root = abs_out_dir.to_path_buf();
    let rel = safe_rel.to_path_buf();

    tokio::task::spawn_blocking(move || -> Result<PathBuf, TransportError> {
        let initial_dest = out_root.join(&rel);
        let parent = initial_dest.parent().unwrap_or(&out_root);
        ensure_safe_dir_tree(&out_root, parent)?;
        note_staging_in(parent);
        check_fat32_limit(parent, expected_size)?;
        let _ = check_writable_space(parent)?;

        verify_and_harden_staged(&stage, expected_size, expected_hash)?;

        // Check if the originally requested path is a planted symlink before collision resolution.
        check_not_symlink(&initial_dest)?;

        let mut candidate = out_root.join(resolve_collision(|c| out_root.join(c).exists(), &rel));
        loop {
            check_not_symlink(&candidate)?;
            match fs::hard_link(&stage, &candidate) {
                Ok(()) => {
                    let _ = fs::remove_file(&stage);
                    sync_parent_dir(&candidate)?;
                    return Ok(candidate);
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    candidate =
                        out_root.join(resolve_collision(|c| out_root.join(c).exists(), &rel));
                }
                Err(err) if is_cross_device(&err) => {
                    if candidate.exists() {
                        candidate =
                            out_root.join(resolve_collision(|c| out_root.join(c).exists(), &rel));
                        continue;
                    }
                    atomic_rename_or_copy(&stage, &candidate)?;
                    return Ok(candidate);
                }
                Err(_) if !candidate.exists() => {
                    // Filesystems without hard links (e.g., FAT32/exFAT/network shares).
                    atomic_rename_or_copy(&stage, &candidate)?;
                    return Ok(candidate);
                }
                Err(_) => {
                    candidate =
                        out_root.join(resolve_collision(|c| out_root.join(c).exists(), &rel));
                }
            }
        }
    })
    .await
    .map_err(|e| TransportError::Blobs(format!("publish blocking task failed: {e}")))?
}

fn verify_and_harden_staged(
    stage: &Path,
    expected_size: u64,
    expected_hash: [u8; 32],
) -> Result<(), TransportError> {
    let meta = fs::symlink_metadata(stage)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
            path: stage.to_path_buf(),
        }));
    }
    if meta.len() != expected_size {
        let _ = fs::remove_file(stage);
        return Err(TransportError::Safety(SafetyError::SizeMismatch {
            expected: expected_size,
            actual: meta.len(),
        }));
    }

    let file = OpenOptions::new().read(true).write(true).open(stage)?;
    let actual_hash = if expected_size >= 64 * 1024 {
        let mut hasher = blake3::Hasher::new();
        if hasher.update_mmap_rayon(stage).is_ok() {
            *hasher.finalize().as_bytes()
        } else {
            let mut fallback = blake3::Hasher::new();
            fallback.update_reader(&file)?;
            *fallback.finalize().as_bytes()
        }
    } else {
        let mut hasher = blake3::Hasher::new();
        hasher.update_reader(&file)?;
        *hasher.finalize().as_bytes()
    };
    if actual_hash != expected_hash {
        drop(file);
        let _ = fs::remove_file(stage);
        return Err(TransportError::Safety(SafetyError::HashMismatch {
            expected: expected_hash,
            actual: actual_hash,
        }));
    }

    apply_safe_permissions(&file)?;
    file.sync_all()?;
    Ok(())
}

fn check_not_symlink(path: &Path) -> Result<(), TransportError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
            path: path.to_path_buf(),
        }));
    }
    Ok(())
}

#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
fn apply_safe_permissions(file: &File) -> Result<(), TransportError> {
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

#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
fn sync_parent_dir(path: &Path) -> Result<(), TransportError> {
    #[cfg(unix)]
    {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let dir = File::open(parent)?;
        dir.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn is_cross_device(err: &io::Error) -> bool {
    #[cfg(unix)]
    {
        err.kind() == io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(18)
    }
    #[cfg(not(unix))]
    {
        err.kind() == io::ErrorKind::CrossesDevices
    }
}
