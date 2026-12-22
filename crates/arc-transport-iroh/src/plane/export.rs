//! Parallel bounded collection export, local dedup and partial-file recovery.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use arc_safety::{ResumableReceiverFile, SafetyError, copy_or_reflink, resolve_collision};
use arc_storage::{ArcStore, HistoryFile, HistoryRecord, HistoryStatus};
use iroh_blobs::{
    Hash, HashAndFormat,
    api::{
        blobs::{BlobStatus, ExportOptions},
        proto::ExportMode,
    },
    format::collection::Collection,
};
use n0_future::{FuturesUnordered, StreamExt};
use tokio::sync::Semaphore;
use tracing::{debug, warn};

use super::TempFileCleanup;
use super::download::download_capped_shared;
use super::fetch::FetchContext;
use super::paths::{
    check_writable_space, ensure_safe_dir_tree, hash_regular_file, prepare_export_staging_path,
    sanitize_safe_rel_path,
};
use super::publish::{lock_content, publish_staged_file};
use super::staging::note_staging_in;
use crate::error::TransportError;

/// Bounded concurrency for multi-file export + verification + publish.
pub(super) const MAX_CONCURRENT_EXPORTS: usize = 16;

/// Exports one verified blob from the receive store to `target`, returning its size.
pub(super) async fn export_blob(
    ctx: &FetchContext<'_>,
    hash: Hash,
    target: &Path,
) -> Result<u64, TransportError> {
    ctx.recv_store
        .blobs()
        .export_with_opts(ExportOptions {
            hash,
            mode: ExportMode::Copy,
            target: target.to_path_buf(),
        })
        .finish()
        .await
        .map_err(|e| TransportError::Blobs(format!("export failed: {e}")))
}

/// Size of a completely downloaded blob in the receive store.
pub(super) async fn blob_size(ctx: &FetchContext<'_>, hash: Hash) -> Result<u64, TransportError> {
    match ctx.recv_store.blobs().status(hash).await {
        Ok(BlobStatus::Complete { size }) => Ok(size),
        Ok(_) => Err(TransportError::Blobs(format!("blob {hash} is incomplete"))),
        Err(e) => Err(TransportError::Blobs(format!("blob status failed: {e}"))),
    }
}

/// Writes every selected collection entry below `abs_out_dir` with bounded parallelism
/// (`MAX_CONCURRENT_EXPORTS = 16`), preserving deterministic output ordering by manifest index
/// and enforcing `remaining_download_cap` on any re-fetch fallback (never `u64::MAX`).
pub(super) async fn export_collection(
    ctx: &FetchContext<'_>,
    peer_id: iroh::EndpointId,
    collection: &Collection,
    selection: Option<&[usize]>,
    abs_out_dir: &Path,
    remaining_download_cap: u64,
) -> Result<Vec<HistoryFile>, TransportError> {
    let mut regular_entries: Vec<(usize, String, Hash)> = Vec::new();

    // Create empty directories upfront and collect selected regular files in manifest order.
    for (idx, (raw_name, blob_hash)) in collection.iter().enumerate() {
        if selection.is_some_and(|selected| !selected.contains(&idx)) {
            continue;
        }
        // Empty folders travel as entries whose name ends in `/`.
        if let Some(dir_name) = raw_name.strip_suffix('/') {
            let dir = abs_out_dir.join(sanitize_safe_rel_path(dir_name)?);
            ensure_safe_dir_tree(abs_out_dir, &dir)?;
            continue;
        }
        regular_entries.push((idx, raw_name.clone(), *blob_hash));
    }

    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_EXPORTS));
    let refetch_budget = Arc::new(AtomicU64::new(0));
    let mut in_flight = FuturesUnordered::new();
    let mut published: Vec<(usize, HistoryFile)> = Vec::with_capacity(regular_entries.len());

    for (idx, raw_name, blob_hash) in regular_entries {
        while in_flight.len() >= MAX_CONCURRENT_EXPORTS {
            let item = in_flight.next().await.ok_or_else(|| {
                TransportError::Blobs("export queue unexpectedly empty".to_owned())
            })??;
            published.push(item);
        }

        let sem = Arc::clone(&semaphore);
        let budget = Arc::clone(&refetch_budget);
        in_flight.push(async move {
            let _permit = sem
                .acquire_owned()
                .await
                .map_err(|e| TransportError::Blobs(format!("export semaphore closed: {e}")))?;
            let file = export_one_entry(
                ctx,
                peer_id,
                &raw_name,
                blob_hash,
                abs_out_dir,
                &budget,
                remaining_download_cap,
            )
            .await?;
            Ok::<_, TransportError>((idx, file))
        });
    }

    while let Some(res) = in_flight.next().await {
        published.push(res?);
    }

    published.sort_by_key(|(idx, _)| *idx);
    Ok(published.into_iter().map(|(_, file)| file).collect())
}

async fn export_one_entry(
    ctx: &FetchContext<'_>,
    peer_id: iroh::EndpointId,
    raw_name: &str,
    blob_hash: Hash,
    abs_out_dir: &Path,
    refetch_budget: &AtomicU64,
    remaining_download_cap: u64,
) -> Result<HistoryFile, TransportError> {
    let safe_rel = sanitize_safe_rel_path(raw_name)?;
    let _lock = lock_content(abs_out_dir, *blob_hash.as_bytes()).await;

    if let Some(file) =
        try_local_dedup_into(ctx.history_store, blob_hash, None, abs_out_dir, &safe_rel).await?
    {
        return Ok(file);
    }

    let stage_path = prepare_export_staging_path(abs_out_dir, blob_hash)?;
    let _cleanup = TempFileCleanup(stage_path.clone());

    let size = match export_blob(ctx, blob_hash, &stage_path).await {
        Ok(size) => size,
        Err(first_err) => {
            warn!(hash = %blob_hash, error = %first_err, "collection blob export failed; re-fetching with cap");
            download_capped_shared(
                ctx,
                HashAndFormat::raw(blob_hash),
                peer_id,
                refetch_budget,
                remaining_download_cap,
            )
            .await?;
            export_blob(ctx, blob_hash, &stage_path).await?
        }
    };

    let path = publish_staged_file(
        &stage_path,
        abs_out_dir,
        &safe_rel,
        size,
        *blob_hash.as_bytes(),
    )
    .await?;
    Ok(HistoryFile {
        path,
        size,
        blake3: *blob_hash.as_bytes(),
    })
}

/// `D18`: copies an identical file already received earlier instead of writing it from the network.
pub(super) async fn try_local_dedup_into(
    history_store: Option<&ArcStore>,
    hash: Hash,
    expected_size: Option<u64>,
    abs_out_dir: &Path,
    safe_rel: &Path,
) -> Result<Option<HistoryFile>, TransportError> {
    let Some(store) = history_store else {
        return Ok(None);
    };
    let hash_bytes = *hash.as_bytes();
    let Ok(matches) = store.find_history_by_hash(hash_bytes) else {
        return Ok(None);
    };

    let out_root = abs_out_dir.to_path_buf();
    let rel = safe_rel.to_path_buf();

    tokio::task::spawn_blocking(move || -> Result<Option<HistoryFile>, TransportError> {
        let candidates = matches
            .iter()
            .filter(|rec| rec.status == HistoryStatus::Completed)
            .flat_map(HistoryRecord::file_entries)
            .filter(|file| file.blake3 == hash_bytes)
            .filter(|file| expected_size.is_none_or(|size| size == file.size));
        for file in candidates {
            let Ok(meta) = fs::symlink_metadata(&file.path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() != file.size {
                continue;
            }
            if hash_regular_file(&file.path).ok() != Some(hash_bytes) {
                continue;
            }

            let dest_path = out_root.join(resolve_collision(|c| out_root.join(c).exists(), &rel));
            if let Some(parent) = dest_path.parent() {
                ensure_safe_dir_tree(&out_root, parent)?;
            }
            copy_or_reflink(&file.path, &dest_path)?;
            debug!(
                src = %file.path.display(),
                dst = %dest_path.display(),
                hash = %hash,
                "satisfied fetch via D18 local content-addressed dedup"
            );
            return Ok(Some(HistoryFile {
                path: dest_path,
                ..file
            }));
        }
        Ok(None)
    })
    .await
    .map_err(|e| TransportError::Blobs(format!("local dedup blocking task failed: {e}")))?
}

/// `D05`: publishes a complete `.partial` left by an interrupted run, discarding a corrupt one.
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

        note_staging_in(&out_root);
        let dest_path = out_root.join(resolve_collision(|c| out_root.join(c).exists(), &rel));
        if let Some(parent) = dest_path.parent() {
            ensure_safe_dir_tree(&out_root, parent)?;
            note_staging_in(parent);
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
