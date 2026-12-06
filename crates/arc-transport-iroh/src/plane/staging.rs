//! Removes the `.arc-tmp` staging folders that receiving leaves behind.
//!
//! Concurrent downloads can share a staging folder, so folders are only removed once no
//! download is running. Removal never touches a folder that still holds a partial file.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};

#[derive(Default)]
struct Registry {
    active: usize,
    folders: HashSet<PathBuf>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

/// Held for the duration of one download.
pub(super) struct StagingSession(());

impl StagingSession {
    pub(super) fn begin() -> Self {
        let mut registry = REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
        registry.active = registry.active.saturating_add(1);
        Self(())
    }
}

impl Drop for StagingSession {
    fn drop(&mut self) {
        let mut registry = REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
        registry.active = registry.active.saturating_sub(1);
        if registry.active == 0 {
            for folder in registry.folders.drain() {
                remove_if_empty(&folder);
            }
        }
    }
}

/// Records that `dest_dir` may now contain a staging folder.
pub(super) fn note_staging_in(dest_dir: &Path) {
    let mut registry = REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
    registry.folders.insert(dest_dir.join(".arc-tmp"));
}

fn remove_if_empty(folder: &Path) {
    // A symlink is never ours to remove, and `remove_dir` refuses a folder with content.
    if fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir()) {
        let _ = fs::remove_dir(folder);
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn empty_staging_folders_go_once_the_last_download_ends() {
        let root = tempfile::tempdir().expect("tempdir");
        let empty = root.path().join("empty");
        let kept = root.path().join("kept");
        for dir in [&empty, &kept] {
            fs::create_dir_all(dir.join(".arc-tmp")).expect("create staging folder");
        }
        fs::write(kept.join(".arc-tmp/half.partial"), b"half").expect("write partial");

        let first = StagingSession::begin();
        let second = StagingSession::begin();
        note_staging_in(&empty);
        note_staging_in(&kept);
        drop(first);
        assert!(
            empty.join(".arc-tmp").exists(),
            "removed while still in use"
        );
        drop(second);
        assert!(!empty.join(".arc-tmp").exists());
        assert!(kept.join(".arc-tmp/half.partial").exists());
    }
}
