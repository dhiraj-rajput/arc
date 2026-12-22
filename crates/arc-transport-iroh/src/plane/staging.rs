//! Removes the `.arc-tmp` staging folders that receiving leaves behind.
//!
//! Tracks active downloads per destination directory so completing a download in directory A
//! cleans up `A/.arc-tmp` immediately even while an unrelated download is active in directory B.
//! Removal never touches a folder that still holds a `.partial` file.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};

#[derive(Default)]
struct Registry {
    active_by_root: HashMap<PathBuf, usize>,
    folders_by_root: HashMap<PathBuf, HashSet<PathBuf>>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

/// Held for the duration of one download into `root_dir`.
pub(super) struct StagingSession {
    root_dir: PathBuf,
}

impl StagingSession {
    pub(super) fn begin(root_dir: &Path) -> Self {
        let root = root_dir.to_path_buf();
        let mut registry = REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
        let count = registry.active_by_root.entry(root.clone()).or_insert(0);
        *count = count.saturating_add(1);
        registry
            .folders_by_root
            .entry(root.clone())
            .or_default()
            .insert(root.join(".arc-tmp"));
        Self { root_dir: root }
    }
}

impl Drop for StagingSession {
    fn drop(&mut self) {
        let folders_to_clean = {
            let mut registry = REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
            let remaining = match registry.active_by_root.get_mut(&self.root_dir) {
                Some(count) => {
                    *count = count.saturating_sub(1);
                    *count
                }
                None => 0,
            };
            if remaining == 0 {
                registry.active_by_root.remove(&self.root_dir);
                registry.folders_by_root.remove(&self.root_dir)
            } else {
                None
            }
        };

        if let Some(folders) = folders_to_clean {
            for folder in folders {
                remove_if_empty(&folder);
            }
        }
    }
}

/// Records that `dest_dir` may now contain a `.arc-tmp` staging folder under an active session.
pub(super) fn note_staging_in(dest_dir: &Path) {
    let tmp_folder = dest_dir.join(".arc-tmp");
    let mut registry = REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
    let owner_root = registry
        .active_by_root
        .keys()
        .filter(|root| dest_dir.starts_with(root))
        .max_by_key(|root| root.components().count())
        .cloned();
    if let Some(root) = owner_root {
        registry
            .folders_by_root
            .entry(root)
            .or_default()
            .insert(tmp_folder);
    } else {
        // No active session owns this directory; best-effort cleanup if already empty.
        drop(registry);
        remove_if_empty(&tmp_folder);
    }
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
    fn empty_staging_folders_go_per_directory_when_downloads_end() {
        let root = tempfile::tempdir().expect("tempdir");
        let dir_a = root.path().join("dir-a");
        let dir_b = root.path().join("dir-b");
        let kept = root.path().join("kept");
        for dir in [&dir_a, &dir_b, &kept] {
            fs::create_dir_all(dir.join(".arc-tmp")).expect("create staging folder");
        }
        fs::write(kept.join(".arc-tmp/half.partial"), b"half").expect("write partial");

        let a1 = StagingSession::begin(&dir_a);
        let a2 = StagingSession::begin(&dir_a);
        let b1 = StagingSession::begin(&dir_b);
        let k1 = StagingSession::begin(&kept);
        note_staging_in(&dir_a);
        note_staging_in(&dir_b);
        note_staging_in(&kept);

        // Dropping one session in dir_a keeps dir_a/.arc-tmp while a2 is active.
        drop(a1);
        assert!(dir_a.join(".arc-tmp").exists());

        // Dropping b1 removes dir_b/.arc-tmp immediately even though dir_a is still active!
        drop(b1);
        assert!(!dir_b.join(".arc-tmp").exists());
        assert!(dir_a.join(".arc-tmp").exists());

        // Dropping a2 cleans dir_a/.arc-tmp; kept/.arc-tmp stays because it has a .partial file.
        drop(a2);
        drop(k1);
        assert!(!dir_a.join(".arc-tmp").exists());
        assert!(kept.join(".arc-tmp/half.partial").exists());
    }
}
