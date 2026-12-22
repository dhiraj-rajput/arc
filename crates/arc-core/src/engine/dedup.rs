//! Local content-addressed deduplication using transfer history (`D18`).

use std::fs;
use std::path::{Path, PathBuf};

use arc_safety::{copy_or_reflink, resolve_collision, sanitize_component};
use arc_storage::HistoryStatus;

use super::verify::hash_file_blake3;
use super::{ArcEngine, Clock, CoreError, DataPlane, EventSink, Fs, RootHash, Transport};

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Checks whether a completed local file with `root_hash` already exists in history and
    /// copies/reflinks it into `out_dir` without network I/O (`D18`).
    pub fn check_local_dedup(
        &self,
        root_hash: RootHash,
        out_dir: &Path,
    ) -> Result<Option<PathBuf>, CoreError> {
        let Some(store) = &self.store else {
            return Ok(None);
        };

        if let Ok(out_meta) = fs::symlink_metadata(out_dir)
            && out_meta.file_type().is_symlink()
        {
            return Err(CoreError::Safety(
                arc_safety::SafetyError::SymlinkAtDestination {
                    path: out_dir.to_path_buf(),
                },
            ));
        }

        let matches = store.find_history_by_hash(root_hash)?;
        for (rec, file) in matches
            .iter()
            .filter(|rec| rec.status == HistoryStatus::Completed)
            .flat_map(|rec| rec.file_entries().into_iter().map(move |f| (rec, f)))
            .filter(|(_, file)| file.blake3 == root_hash)
        {
            let Ok(meta) = fs::symlink_metadata(&file.path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() != file.size {
                continue;
            }
            let Ok((actual_hash, _)) = hash_file_blake3(&file.path) else {
                continue;
            };
            if actual_hash != root_hash {
                continue;
            }

            fs::create_dir_all(out_dir).map_err(arc_safety::SafetyError::from)?;

            let raw_name = file
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| rec.file_name.clone());
            let safe_rel = PathBuf::from(sanitize_component(&raw_name));
            let chosen_rel = resolve_collision(
                |rel| fs::symlink_metadata(out_dir.join(rel)).is_ok(),
                &safe_rel,
            );
            let dest_path = out_dir.join(chosen_rel);
            copy_or_reflink(&file.path, &dest_path)?;
            return Ok(Some(dest_path));
        }

        Ok(None)
    }
}
