//! Startup `.arc-tmp` stale partial-file janitor (`L07`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use arc_storage::{ArcStore, janitor_clean_tmp};
use tracing::{debug, warn};

use crate::TMP_JANITOR_MAX_AGE_SECS;
use crate::env::resolve_default_downloads_dir;

/// Collects candidate `.arc-tmp` directories from persisted resume records BEFORE
/// `reconcile_on_startup` deletes promoted or orphaned rows.
pub(crate) fn collect_pre_reconcile_tmp_dirs(store: &ArcStore) -> BTreeSet<PathBuf> {
    let mut dirs = BTreeSet::new();
    let Ok(resumes) = store.list_resumes() else {
        return dirs;
    };
    for rec in resumes {
        if let Some(parent) = rec.temp_path.parent() {
            dirs.insert(parent.to_path_buf());
        }
        if let Some(out_dir) = rec.out_dir {
            dirs.insert(out_dir.join(".arc-tmp"));
        }
        if let Some(dest_parent) = rec.dest_path.parent() {
            dirs.insert(dest_parent.join(".arc-tmp"));
        }
    }
    dirs
}

/// Cleans stale `.partial` files across default and custom download `.arc-tmp` directories,
/// while preserving active post-reconciliation resumable temp files.
pub(crate) fn run_startup_tmp_janitor(
    store: &ArcStore,
    data_dir: &Path,
    mut tmp_dirs: BTreeSet<PathBuf>,
    now_unix: u64,
) {
    let resumes = match store.list_resumes() {
        Ok(list) => list,
        Err(err) => {
            warn!(error = %err, "failed to list resumable transfers for startup janitor");
            Vec::new()
        }
    };

    let active_temps: Vec<PathBuf> = resumes.iter().map(|r| r.temp_path.clone()).collect();
    tmp_dirs.insert(data_dir.join(".arc-tmp"));
    tmp_dirs.insert(resolve_default_downloads_dir(data_dir).join(".arc-tmp"));
    for temp in &active_temps {
        if let Some(parent) = temp.parent() {
            tmp_dirs.insert(parent.to_path_buf());
        }
    }

    for tmp_dir in tmp_dirs {
        match janitor_clean_tmp(&tmp_dir, &active_temps, TMP_JANITOR_MAX_AGE_SECS, now_unix) {
            Ok(removed) if !removed.is_empty() => {
                debug!(
                    dir = %tmp_dir.display(),
                    removed = removed.len(),
                    "janitor removed stale .partial temp files"
                );
            }
            Ok(_) => {}
            Err(err) => {
                warn!(
                    dir = %tmp_dir.display(),
                    error = %err,
                    "startup .arc-tmp janitor failed"
                );
            }
        }
    }
}
