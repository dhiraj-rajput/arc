//! Collection export, local dedup, partial recovery and staged publishing.

use super::paths::{
    check_writable_space, ensure_safe_dir_tree, hash_regular_file, prepare_export_staging_path,
    sanitize_safe_rel_path,
};
use super::{
    ArcStore, AtomicReceiverFile, Collection, ExportMode, ExportOptions, FetchContext, File, Hash,
    HashAndFormat, HistoryStatus, Path, PathBuf, ResumableReceiverFile, SafetyError, Shuffled,
    TempFileCleanup, TransportError, copy_or_reflink, debug, fs, io, resolve_collision, warn,
};

pub(super) async fn export_collection(
    ctx: &FetchContext<'_>,
    peer_id: iroh::EndpointId,
    collection: &Collection,
    selection: Option<&[usize]>,
    abs_out_dir: &Path,
) -> Result<(u64, u64), TransportError> {
    let mut files_received: u64 = 0;
    let mut bytes_received: u64 = 0;

    for (idx, (raw_name, blob_hash)) in collection.iter().enumerate() {
        if let Some(selected) = selection
            && !selected.contains(&idx)
        {
            continue;
        }

        let safe_rel = sanitize_safe_rel_path(raw_name)?;

        if let Some((_, dedup_bytes)) =
            try_local_dedup_into(ctx.history_store, *blob_hash, None, abs_out_dir, &safe_rel)
                .await?
        {
            files_received = files_received.saturating_add(1);
            bytes_received = bytes_received.saturating_add(dedup_bytes);
            continue;
        }

        let stage_path = prepare_export_staging_path(abs_out_dir, *blob_hash)?;
        let _cleanup = TempFileCleanup(stage_path.clone());

        let exported_bytes = match ctx
            .recv_store
            .blobs()
            .export_with_opts(ExportOptions {
                hash: *blob_hash,
                mode: ExportMode::Copy,
                target: stage_path.clone(),
            })
            .finish()
            .await
        {
            Ok(bytes) => bytes,
            Err(first_err) => {
                warn!(hash = %blob_hash, error = %first_err, "collection blob export failed; re-fetching");
                ctx.downloader
                    .download(HashAndFormat::raw(*blob_hash), Shuffled::new(vec![peer_id]))
                    .await
                    .map_err(|e| {
                        TransportError::Blobs(format!("re-fetch collection blob failed: {e}"))
                    })?;
                ctx.recv_store
                    .blobs()
                    .export_with_opts(ExportOptions {
                        hash: *blob_hash,
                        mode: ExportMode::Copy,
                        target: stage_path.clone(),
                    })
                    .finish()
                    .await
                    .map_err(|e| {
                        TransportError::Blobs(format!("export collection blob failed: {e}"))
                    })?
            }
        };

        let _published = publish_staged_file(
            &stage_path,
            abs_out_dir,
            &safe_rel,
            exported_bytes,
            *blob_hash.as_bytes(),
        )
        .await?;

        files_received = files_received.saturating_add(1);
        bytes_received = bytes_received.saturating_add(exported_bytes);
    }

    Ok((files_received, bytes_received))
}

pub(super) async fn try_local_dedup_into(
    history_store: Option<&ArcStore>,
    root_hash: Hash,
    expected_size: Option<u64>,
    abs_out_dir: &Path,
    safe_rel: &Path,
) -> Result<Option<(PathBuf, u64)>, TransportError> {
    let Some(store) = history_store else {
        return Ok(None);
    };
    let hash_bytes = *root_hash.as_bytes();
    let Ok(matches) = store.find_history_by_hash(hash_bytes) else {
        return Ok(None);
    };

    let out_root = abs_out_dir.to_path_buf();
    let rel = safe_rel.to_path_buf();

    tokio::task::spawn_blocking(move || -> Result<Option<(PathBuf, u64)>, TransportError> {
        for rec in matches {
            if rec.status != HistoryStatus::Completed {
                continue;
            }
            if let Some(exp) = expected_size
                && rec.total_bytes != exp
            {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&rec.dest_path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() != rec.total_bytes {
                continue;
            }
            let Ok(actual_hash) = hash_regular_file(&rec.dest_path) else {
                continue;
            };
            if actual_hash != hash_bytes {
                continue;
            }

            let resolved_rel = resolve_collision(|cand| out_root.join(cand).exists(), &rel);
            let dest_path = out_root.join(resolved_rel);
            if let Some(parent) = dest_path.parent() {
                ensure_safe_dir_tree(&out_root, parent)?;
            }
            copy_or_reflink(&rec.dest_path, &dest_path)?;
            debug!(
                src = %rec.dest_path.display(),
                dst = %dest_path.display(),
                hash = %root_hash,
                "satisfied fetch via D18 local content-addressed dedup"
            );
            return Ok(Some((dest_path, rec.total_bytes)));
        }
        Ok(None)
    })
    .await
    .map_err(|e| TransportError::Blobs(format!("local dedup blocking task failed: {e}")))?
}

pub(super) async fn try_recover_or_clean_partial(
    abs_out_dir: &Path,
    safe_rel: &Path,
    expected_size: u64,
    expected_hash: [u8; 32],
) -> Result<Option<PathBuf>, TransportError> {
    let out_root = abs_out_dir.to_path_buf();
    let rel = safe_rel.to_path_buf();

    tokio::task::spawn_blocking(move || -> Result<Option<PathBuf>, TransportError> {
        let hex = blake3::Hash::from(expected_hash).to_hex();
        let partial_path = out_root.join(".arc-tmp").join(format!("{hex}.partial"));
        let meta = match fs::symlink_metadata(&partial_path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(TransportError::Io(err)),
        };

        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
                path: partial_path,
            }));
        }

        if meta.len() != expected_size {
            warn!(
                path = %partial_path.display(),
                actual_len = meta.len(),
                expected_size,
                "discarding truncated/mismatched .partial file before re-fetch (D05)"
            );
            fs::remove_file(&partial_path)?;
            return Ok(None);
        }

        let resolved_rel = resolve_collision(|cand| out_root.join(cand).exists(), &rel);
        let dest_path = out_root.join(&resolved_rel);
        if let Some(parent) = dest_path.parent() {
            ensure_safe_dir_tree(&out_root, parent)?;
        }

        let resumable = ResumableReceiverFile::open_or_create(
            &dest_path,
            expected_size,
            expected_hash,
            check_writable_space,
        )?;

        match resumable.commit() {
            Ok(published) => {
                debug!(path = %published.display(), "resumed and verified intact .partial file");
                Ok(Some(published))
            }
            Err(SafetyError::HashMismatch { .. } | SafetyError::SizeMismatch { .. }) => {
                warn!(
                    path = %partial_path.display(),
                    "corrupted .partial file detected by ResumableReceiverFile; recovering via re-fetch (D05)"
                );
                let _ = fs::remove_file(&partial_path);
                Ok(None)
            }
            Err(err) => Err(TransportError::Safety(err)),
        }
    })
    .await
    .map_err(|e| TransportError::Blobs(format!("partial recovery task failed: {e}")))?
}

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
        let resolved_rel = resolve_collision(|candidate| out_root.join(candidate).exists(), &rel);
        let dest_path = out_root.join(&resolved_rel);

        if let Some(parent) = dest_path.parent() {
            ensure_safe_dir_tree(&out_root, parent)?;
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

        let final_path = atomic.commit()?;
        Ok(final_path)
    })
    .await
    .map_err(|e| TransportError::Blobs(format!("publish blocking task failed: {e}")))?
}
