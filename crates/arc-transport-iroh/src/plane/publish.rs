//! Moving verified bytes from the blob store into the destination directory.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use arc_safety::{AtomicReceiverFile, resolve_collision};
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

/// Copies a staged export to `abs_out_dir/safe_rel`, verifying size and hash. An existing
/// file is never replaced: the new one is published under a numbered name instead.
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
        let wanted = out_root.join(&rel);
        let dest_path = out_root.join(resolve_collision(|c| out_root.join(c).exists(), &rel));

        if let Some(parent) = dest_path.parent() {
            ensure_safe_dir_tree(&out_root, parent)?;
            note_staging_in(parent);
        }

        let mut atomic = AtomicReceiverFile::create(
            &dest_path,
            expected_size,
            expected_hash,
            check_writable_space,
        )?;

        let mut src = File::open(&stage)?;
        io::copy(&mut src, &mut atomic)?;
        drop(src);
        let _ = fs::remove_file(&stage);

        Ok(atomic.commit_keep_both(&wanted)?)
    })
    .await
    .map_err(|e| TransportError::Blobs(format!("publish blocking task failed: {e}")))?
}
