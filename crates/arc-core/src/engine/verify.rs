//! Post-transfer file and folder BLAKE3 verification (`arc verify`).

use std::fs::{self, File};
use std::io::Read as _;
use std::path::Path;

use arc_safety::sanitize_display;
use arc_storage::{HistoryFile, HistoryStatus};

use super::{
    ArcEngine, Clock, CoreError, DISPLAY_WIDTH_CAP, DataPlane, EventSink, Fs, Transport,
    VerifyOutcome, encode_hex,
};

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Verifies a previously received file or folder against recorded history using BLAKE3
    /// (`arc verify`).
    pub fn verify_received_file(&self, path: &Path) -> Result<VerifyOutcome, CoreError> {
        let store = self
            .store
            .as_ref()
            .ok_or_else(|| CoreError::DataPlane("persistent store is not attached".to_owned()))?;

        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(CoreError::Safety(arc_safety::SafetyError::PathNotFound {
                    path: path.to_path_buf(),
                }));
            }
            Err(err) => return Err(CoreError::Safety(arc_safety::SafetyError::from(err))),
        };
        if meta.file_type().is_symlink() {
            return Err(CoreError::Safety(
                arc_safety::SafetyError::SymlinkAtDestination {
                    path: path.to_path_buf(),
                },
            ));
        }

        let history = store.list_history(usize::MAX)?;
        let canonical = fs::canonicalize(path).ok();
        let candidates = [Some(path), canonical.as_deref()];
        let completed = || {
            history
                .iter()
                .filter(|r| r.status == HistoryStatus::Completed)
        };

        if meta.is_dir() {
            let files = candidates.iter().flatten().find_map(|dir| {
                completed().find_map(|rec| {
                    let below: Vec<_> = rec
                        .file_entries()
                        .into_iter()
                        .filter(|f| f.path.starts_with(dir))
                        .collect();
                    (!below.is_empty()).then_some(below)
                })
            });
            let Some(files) = files else {
                return Ok(VerifyOutcome {
                    path: path.to_path_buf(),
                    ok: false,
                    expected_hash: String::new(),
                    actual_hash: String::new(),
                    bytes: 0,
                    message: format!(
                        "no completed transfer history found for {}",
                        sanitize_display(&path.to_string_lossy(), DISPLAY_WIDTH_CAP)
                    ),
                });
            };
            return Ok(verify_folder(path, &files));
        }
        if !meta.is_file() {
            return Err(CoreError::Safety(arc_safety::SafetyError::InvalidPath(
                format!("target is not a regular file: {}", path.display()),
            )));
        }

        let (actual_hash, bytes) = hash_file_blake3(path)?;
        let actual_hex = encode_hex(&actual_hash);
        let expected = candidates.iter().flatten().find_map(|target| {
            completed().find_map(|rec| rec.file_entries().into_iter().find(|f| f.path == *target))
        });

        let Some(file) = expected else {
            return Ok(VerifyOutcome {
                path: path.to_path_buf(),
                ok: false,
                expected_hash: String::new(),
                actual_hash: actual_hex,
                bytes,
                message: format!(
                    "no completed transfer history found for {}",
                    sanitize_display(&path.to_string_lossy(), DISPLAY_WIDTH_CAP)
                ),
            });
        };

        let ok = actual_hash == file.blake3 && bytes == file.size;
        let message = if ok {
            "BLAKE3 checksum verified".to_owned()
        } else if bytes != file.size {
            format!(
                "integrity check failed: size mismatch (expected {} bytes, got {} bytes)",
                file.size, bytes
            )
        } else {
            "integrity check failed: BLAKE3 hash mismatch (file modified or corrupted)".to_owned()
        };

        Ok(VerifyOutcome {
            path: path.to_path_buf(),
            ok,
            expected_hash: encode_hex(&file.blake3),
            actual_hash: actual_hex,
            bytes,
            message,
        })
    }
}

pub(super) fn hash_file_blake3(path: &Path) -> Result<([u8; 32], u64), CoreError> {
    let mut file = File::open(path).map_err(arc_safety::SafetyError::from)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 65_536];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(arc_safety::SafetyError::from)?;
        if n == 0 {
            break;
        }
        let slice = buf.get(..n).unwrap_or(&[]);
        hasher.update(slice);
        let n_u64 = u64::try_from(n).unwrap_or(u64::MAX);
        total = total.saturating_add(n_u64);
    }
    Ok((*hasher.finalize().as_bytes(), total))
}

fn verify_folder(path: &Path, files: &[HistoryFile]) -> VerifyOutcome {
    let mut bytes: u64 = 0;
    let failed: Vec<&HistoryFile> = files
        .iter()
        .filter(|file| {
            let Ok(meta) = fs::symlink_metadata(&file.path) else {
                return true;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                return true;
            }
            match hash_file_blake3(&file.path) {
                Ok((hash, len)) => {
                    bytes = bytes.saturating_add(len);
                    hash != file.blake3 || len != file.size
                }
                Err(_) => true,
            }
        })
        .collect();
    let message = failed.first().map_or_else(
        || format!("BLAKE3 checksum verified for {} file(s)", files.len()),
        |first| {
            format!(
                "integrity check failed for {} of {} file(s), first: {}",
                failed.len(),
                files.len(),
                sanitize_display(&first.path.to_string_lossy(), DISPLAY_WIDTH_CAP)
            )
        },
    );
    VerifyOutcome {
        path: path.to_path_buf(),
        ok: failed.is_empty(),
        expected_hash: String::new(),
        actual_hash: String::new(),
        bytes,
        message,
    }
}
