//! Transfer control (pause/resume/cancel), local dedup, verification and history queries.

use super::{
    ArcEngine, Clock, CoreError, CoreEvent, DISPLAY_WIDTH_CAP, DataPlane, EventSink, Fs,
    HistoryFile, HistoryRecord, HistoryStatus, Path, PathBuf, RootHash, TrackedTransfer,
    TransferLifecycle, TransferSnapshot, Transport, VerifyOutcome, copy_or_reflink, encode_hex,
    hash_file_blake3, resolve_collision, sanitize_component, sanitize_display, sanitize_rel_path,
    snapshot_file, verify_unchanged,
};
use crate::state::OfferDirection;

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Records the on-disk source file fingerprint for `transfer_id` so resume can reject drift (`D13`).
    pub fn register_transfer_source(
        &self,
        transfer_id: &str,
        source_path: PathBuf,
    ) -> Result<(), CoreError> {
        let fp = match snapshot_file(&source_path) {
            Ok(fp) => fp,
            Err(
                arc_safety::SafetyError::SourceChanged { path }
                | arc_safety::SafetyError::SourceDeleted { path },
            ) => return Err(CoreError::SourceDrift { path }),
            Err(other) => return Err(CoreError::Safety(other)),
        };
        let mut guard = self.lock_state();
        let entry =
            guard
                .transfers
                .get_mut(transfer_id)
                .ok_or_else(|| CoreError::TransferNotFound {
                    transfer_id: transfer_id.to_owned(),
                })?;
        entry.source_path = Some(source_path);
        entry.source_fingerprint = Some(fp);
        Ok(())
    }

    /// Pauses an active transfer (`D12`), persisting paused state when [`ArcStore`] is attached.
    pub fn pause_transfer(&self, transfer_id: &str) -> Result<TransferSnapshot, CoreError> {
        let now = self.clock.now_unix();
        let snap = {
            let mut guard = self.lock_state();
            if let Some(entry) = guard.transfers.get_mut(transfer_id) {
                if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                    return Err(CoreError::AlreadyCancelled {
                        transfer_id: transfer_id.to_owned(),
                    });
                }
                if entry.state.is_terminal() {
                    return Err(CoreError::InvalidStateTransition {
                        offer_id: transfer_id.to_owned(),
                        from: entry.state.label(),
                        to: TransferLifecycle::Paused.label(),
                    });
                }
                entry.paused = true;
                entry.state = TransferLifecycle::Paused;
                entry.notify.notify_waiters();
                entry.snapshot()
            } else {
                drop(guard);
                let Some(store) = &self.store else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let Some(rec) = store.get_resume(transfer_id)? else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let mut tracked = TrackedTransfer::new(rec.transfer_id, rec.total_bytes, now);
                tracked.paused = true;
                tracked.state = TransferLifecycle::Paused;
                let snap = tracked.snapshot();
                let mut guard = self.lock_state();
                guard.transfers.insert(transfer_id.to_owned(), tracked);
                snap
            }
        };

        if let Some(store) = &self.store {
            let _ = store.set_paused(transfer_id, true, now)?;
        }

        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.to_owned(),
            state: TransferLifecycle::Paused.label(),
            bytes_transferred: snap.bytes_transferred,
            total_bytes: snap.total_bytes,
        });

        Ok(snap)
    }

    /// Resumes a paused transfer (`D12`), rejecting resume if the source file drifted (`D13`).
    pub fn resume_transfer(&self, transfer_id: &str) -> Result<TransferSnapshot, CoreError> {
        let now = self.clock.now_unix();
        let source_info = {
            let guard = self.lock_state();
            if let Some(entry) = guard.transfers.get(transfer_id) {
                if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                    return Err(CoreError::AlreadyCancelled {
                        transfer_id: transfer_id.to_owned(),
                    });
                }
                if entry.state.is_terminal() {
                    return Err(CoreError::InvalidStateTransition {
                        offer_id: transfer_id.to_owned(),
                        from: entry.state.label(),
                        to: TransferLifecycle::Active.label(),
                    });
                }
                entry
                    .source_path
                    .as_ref()
                    .and_then(|p| entry.source_fingerprint.map(|fp| (p.clone(), fp)))
            } else {
                drop(guard);
                let Some(store) = &self.store else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let Some(rec) = store.get_resume(transfer_id)? else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let tracked = TrackedTransfer::new(rec.transfer_id, rec.total_bytes, now);
                let mut guard = self.lock_state();
                guard.transfers.insert(transfer_id.to_owned(), tracked);
                None
            }
        };

        if let Some((src_path, fp)) = source_info {
            match verify_unchanged(&src_path, &fp) {
                Ok(()) => {}
                Err(
                    arc_safety::SafetyError::SourceChanged { path }
                    | arc_safety::SafetyError::SourceDeleted { path },
                ) => return Err(CoreError::SourceDrift { path }),
                Err(other) => return Err(CoreError::Safety(other)),
            }
        }

        if let Some(store) = &self.store {
            let _ = store.set_paused(transfer_id, false, now)?;
        }

        let snap = {
            let mut guard = self.lock_state();
            let entry = guard.transfers.get_mut(transfer_id).ok_or_else(|| {
                CoreError::TransferNotFound {
                    transfer_id: transfer_id.to_owned(),
                }
            })?;
            if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                return Err(CoreError::AlreadyCancelled {
                    transfer_id: transfer_id.to_owned(),
                });
            }
            entry.paused = false;
            entry.state = TransferLifecycle::Active;
            entry.notify.notify_waiters();
            entry.snapshot()
        };

        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.to_owned(),
            state: TransferLifecycle::Active.label(),
            bytes_transferred: snap.bytes_transferred,
            total_bytes: snap.total_bytes,
        });

        Ok(snap)
    }

    /// Atomically cancels an active, paused, or verifying transfer (`D10`–`D11`).
    pub fn cancel_transfer(&self, transfer_id: &str) -> Result<TransferSnapshot, CoreError> {
        let snap = {
            let mut guard = self.lock_state();
            let entry = guard.transfers.get_mut(transfer_id).ok_or_else(|| {
                CoreError::TransferNotFound {
                    transfer_id: transfer_id.to_owned(),
                }
            })?;
            if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                return Err(CoreError::AlreadyCancelled {
                    transfer_id: transfer_id.to_owned(),
                });
            }
            if entry.state.is_terminal() || entry.state == TransferLifecycle::Verifying {
                return Err(CoreError::InvalidStateTransition {
                    offer_id: transfer_id.to_owned(),
                    from: entry.state.label(),
                    to: TransferLifecycle::Cancelled.label(),
                });
            }
            entry.mark_cancelled();
            entry.snapshot()
        };

        if let Some(store) = &self.store {
            let _ = store.remove_resume(transfer_id);
        }

        self.events.emit(CoreEvent::TransferFailed {
            transfer_id: transfer_id.to_owned(),
            reason: "transfer cancelled".to_owned(),
        });

        Ok(snap)
    }

    /// Cancels whatever `id` names: a running transfer, or an offer in either direction.
    /// The peer is told when an offer is involved.
    pub async fn cancel(&self, id: &str) -> Result<TransferSnapshot, CoreError> {
        let offer = parse_offer_id(id).and_then(|offer_id| self.get_offer(&offer_id));
        let Some(offer) = offer.filter(|o| !o.state.is_terminal()) else {
            return self.cancel_transfer(id);
        };
        let offer_id = offer.summary.offer_id;
        let downloading = offer.direction == OfferDirection::Inbound
            && self.lock_state().in_flight.contains_key(id);
        if downloading {
            // The running download notices, records the outcome and informs the sender.
            return self.cancel_transfer(id);
        }
        self.cancel_offer(offer_id).await?;
        self.transfer_snapshot(id).map_or_else(
            || {
                let mut tracked = TrackedTransfer::new(id.to_owned(), offer.summary.total_bytes, 0);
                tracked.state = TransferLifecycle::Cancelled;
                Ok(tracked.snapshot())
            },
            Ok,
        )
    }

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

        let matches = store.find_history_by_hash(root_hash)?;
        for (rec, file) in matches
            .iter()
            .filter(|rec| rec.status == HistoryStatus::Completed)
            .flat_map(|rec| rec.file_entries().into_iter().map(move |f| (rec, f)))
            .filter(|(_, file)| file.blake3 == root_hash)
        {
            let Ok(meta) = std::fs::symlink_metadata(&file.path) else {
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

            std::fs::create_dir_all(out_dir).map_err(arc_safety::SafetyError::from)?;
            let safe_rel = sanitize_rel_path(&rec.file_name)
                .unwrap_or_else(|_| PathBuf::from(sanitize_component(&rec.file_name)));
            let chosen_rel = resolve_collision(|rel| out_dir.join(rel).exists(), &safe_rel);
            let dest_path = out_dir.join(chosen_rel);
            if let Some(parent) = dest_path.parent() {
                std::fs::create_dir_all(parent).map_err(arc_safety::SafetyError::from)?;
            }
            copy_or_reflink(&file.path, &dest_path)?;
            return Ok(Some(dest_path));
        }

        Ok(None)
    }

    /// Verifies a previously received file or folder against recorded history using BLAKE3
    /// (`arc verify`).
    pub fn verify_received_file(&self, path: &Path) -> Result<VerifyOutcome, CoreError> {
        let store = self
            .store
            .as_ref()
            .ok_or_else(|| CoreError::DataPlane("persistent store is not attached".to_owned()))?;

        let meta = match std::fs::symlink_metadata(path) {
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
        let canonical = std::fs::canonicalize(path).ok();
        let candidates = [Some(path), canonical.as_deref()];
        let completed = || {
            history
                .iter()
                .filter(|r| r.status == HistoryStatus::Completed)
        };

        if meta.is_dir() {
            // The newest transfer that published anything below this folder.
            let files = candidates
                .iter()
                .flatten()
                .find_map(|dir| {
                    completed().find_map(|rec| {
                        let below: Vec<_> = rec
                            .file_entries()
                            .into_iter()
                            .filter(|f| f.path.starts_with(dir))
                            .collect();
                        (!below.is_empty()).then_some(below)
                    })
                })
                .ok_or_else(|| {
                    CoreError::Safety(arc_safety::SafetyError::InvalidPath(format!(
                        "no completed transfer history found for {}",
                        path.display()
                    )))
                })?;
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

    /// Returns up to `limit` transfer history entries newest-first (`arc history`).
    pub fn list_history(&self, limit: usize) -> Result<Vec<HistoryRecord>, CoreError> {
        let Some(store) = &self.store else {
            return Ok(Vec::new());
        };
        Ok(store.list_history(limit)?)
    }
}

fn parse_offer_id(hex: &str) -> Option<[u8; 16]> {
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(hex, 16).ok().map(u128::to_be_bytes)
}

fn verify_folder(path: &Path, files: &[HistoryFile]) -> VerifyOutcome {
    let mut bytes: u64 = 0;
    let failed: Vec<&HistoryFile> = files
        .iter()
        .filter(|file| match hash_file_blake3(&file.path) {
            Ok((hash, len)) => {
                bytes = bytes.saturating_add(len);
                hash != file.blake3 || len != file.size
            }
            Err(_) => true,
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
