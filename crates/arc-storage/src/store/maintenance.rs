//! Startup reconciliation and temporary-file cleanup.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::{ArcStore, append_and_prune_history};
use crate::error::StorageError;
use crate::models::{HistoryRecord, HistoryStatus, ReconcileReport};
use crate::schema::{HISTORY_TABLE, RESUMES_TABLE};

/// Deletes stale `.partial` files in `tmp_dir` older than `max_age_secs`, keeping `active_temps` intact (`C11`, `L07`).
pub fn janitor_clean_tmp<I, P>(
    tmp_dir: impl AsRef<Path>,
    active_temps: I,
    max_age_secs: u64,
    now_unix: u64,
) -> Result<Vec<PathBuf>, StorageError>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    let tmp_dir = tmp_dir.as_ref();
    let entries = match fs::read_dir(tmp_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(StorageError::Io(err)),
    };

    let mut active_set = HashSet::new();
    for path in active_temps {
        let p = path.as_ref();
        active_set.insert(p.to_path_buf());
        if let Ok(canon) = fs::canonicalize(p) {
            active_set.insert(canon);
        }
    }

    let mut deleted = Vec::new();
    for entry_res in entries {
        let entry = match entry_res {
            Ok(entry) => entry,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(StorageError::Io(err)),
        };
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(StorageError::Io(err)),
        };
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        let is_partial = path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".partial"));
        if !is_partial {
            continue;
        }

        let is_active = active_set.contains(&path)
            || fs::canonicalize(&path).is_ok_and(|canon| active_set.contains(&canon));
        if is_active {
            continue;
        }

        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(StorageError::Io(err)),
        };
        let modified = meta.modified()?;
        let mtime_unix = modified
            .duration_since(UNIX_EPOCH)
            .map_or(0, |dur| dur.as_secs());
        if now_unix.saturating_sub(mtime_unix) > max_age_secs {
            match fs::remove_file(&path) {
                Ok(()) => deleted.push(path),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(StorageError::Io(err)),
            }
        }
    }

    deleted.sort();
    Ok(deleted)
}

impl ArcStore {
    /// Reconciles persisted resume records against files on disk at startup (`C13`, `C14`).
    pub fn reconcile_on_startup(&self, now_unix: u64) -> Result<ReconcileReport, StorageError> {
        let resumes = self.list_resumes()?;
        let mut report = ReconcileReport::default();

        if resumes.is_empty() {
            return Ok(report);
        }

        let write_txn = self.db.begin_write()?;
        let mut temps_to_remove = Vec::new();
        {
            let mut resume_table = write_txn.open_table(RESUMES_TABLE)?;
            let mut history_table = write_txn.open_table(HISTORY_TABLE)?;

            for rec in resumes {
                let dest_matches = verify_dest_file(&rec.dest_path, rec.total_bytes, rec.root_hash);

                if dest_matches {
                    let history_rec = HistoryRecord {
                        transfer_id: rec.transfer_id.clone(),
                        peer_id: rec.peer_id.clone(),
                        file_name: rec.file_name.clone(),
                        dest_path: rec.dest_path.clone(),
                        total_bytes: rec.total_bytes,
                        root_hash: rec.root_hash,
                        status: HistoryStatus::Completed,
                        completed_at_unix: now_unix,
                        error_reason: None,
                        files: Vec::new(),
                    };
                    append_and_prune_history(&mut history_table, &history_rec, now_unix)?;
                    let _ = resume_table.remove(rec.transfer_id.as_str())?;
                    temps_to_remove.push(rec.temp_path);
                    report.promoted.push(rec.transfer_id);
                } else if rec.ticket.is_none() && !rec.temp_path.exists() {
                    let _ = resume_table.remove(rec.transfer_id.as_str())?;
                    report.orphaned.push(rec.transfer_id);
                } else {
                    report.resumable.push(rec.transfer_id);
                }
            }
        }
        write_txn.commit()?;

        for temp_path in temps_to_remove {
            let _ = fs::remove_file(&temp_path);
        }

        Ok(report)
    }
}

/// Checks that `dest_path` is a regular file (not a symlink) whose byte size and BLAKE3 digest match.
fn verify_dest_file(dest_path: &Path, expected_len: u64, expected_hash: [u8; 32]) -> bool {
    let Ok(meta) = fs::symlink_metadata(dest_path) else {
        return false;
    };
    if !meta.file_type().is_file() || meta.len() != expected_len {
        return false;
    }
    let Ok(mut file) = fs::File::open(dest_path) else {
        return false;
    };
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 65_536];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(chunk) = buf.get(..n) {
                    hasher.update(chunk);
                } else {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    *hasher.finalize().as_bytes() == expected_hash
}
