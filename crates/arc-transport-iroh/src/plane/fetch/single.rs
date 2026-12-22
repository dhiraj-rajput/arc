//! Single-blob download, local dedup, `.partial` recovery, and verified publish.

use std::fs;
use std::path::{Path, PathBuf};

use arc_safety::SafetyError;
use arc_storage::HistoryFile;
use iroh_blobs::{Hash, HashAndFormat};
use tracing::warn;

use super::{FetchContext, SingleBlob, cleanup_recv_tags};
use crate::error::TransportError;
use crate::plane::TempFileCleanup;
use crate::plane::download::{download_cap, download_capped};
use crate::plane::export::{export_blob, try_local_dedup_into, try_recover_or_clean_partial};
use crate::plane::paths::prepare_export_staging_path;
use crate::plane::publish::{lock_content, publish_staged_file};

/// Fetches one raw blob into the destination, reusing local copies where possible and
/// retrying once if the staged bytes fail verification.
pub(super) async fn fetch_single_blob(
    ctx: &FetchContext<'_>,
    blob: &SingleBlob<'_>,
) -> Result<HistoryFile, TransportError> {
    let hash_bytes = *blob.hash.as_bytes();
    let _lock = lock_content(blob.out_dir, hash_bytes).await;
    let published = |path: PathBuf| HistoryFile {
        path,
        size: blob.size,
        blake3: hash_bytes,
    };

    if let Some(file) = try_local_dedup_into(
        ctx.history_store,
        blob.hash,
        Some(blob.size),
        blob.out_dir,
        blob.safe_rel,
    )
    .await?
    {
        return Ok(file);
    }
    if let Some(path) =
        try_recover_or_clean_partial(blob.out_dir, blob.safe_rel, blob.size, hash_bytes).await?
    {
        return Ok(published(path));
    }

    let result = match download_and_publish(ctx, blob).await {
        Err(TransportError::Safety(SafetyError::HashMismatch { .. })) => {
            warn!(hash = %blob.hash, "staged blob mismatch; re-fetching verified bytes");
            discard_partial(blob.out_dir, blob.hash)?;
            download_and_publish(ctx, blob).await.map(published)
        }
        other => other.map(published),
    };
    cleanup_recv_tags(ctx, blob.hash).await;
    result
}

/// Exports and publishes a single raw blob that has ALREADY been downloaded into `recv_store`,
/// retrying with one fresh download if the staged bytes fail verification.
pub(super) async fn export_and_publish_already_downloaded(
    ctx: &FetchContext<'_>,
    blob: &SingleBlob<'_>,
) -> Result<HistoryFile, TransportError> {
    let hash_bytes = *blob.hash.as_bytes();
    let _lock = lock_content(blob.out_dir, hash_bytes).await;
    let published = |path: PathBuf| HistoryFile {
        path,
        size: blob.size,
        blake3: hash_bytes,
    };

    let result = match export_and_publish(ctx, blob).await {
        Err(TransportError::Safety(SafetyError::HashMismatch { .. })) => {
            warn!(hash = %blob.hash, "staged blob mismatch; re-fetching verified bytes");
            discard_partial(blob.out_dir, blob.hash)?;
            download_and_publish(ctx, blob).await.map(published)
        }
        other => other.map(published),
    };
    cleanup_recv_tags(ctx, blob.hash).await;
    result
}

async fn download_and_publish(
    ctx: &FetchContext<'_>,
    blob: &SingleBlob<'_>,
) -> Result<PathBuf, TransportError> {
    download_capped(
        ctx,
        HashAndFormat::raw(blob.hash),
        blob.peer_id,
        download_cap(blob.size, blob.file_allowance),
    )
    .await?;

    export_and_publish(ctx, blob).await
}

async fn export_and_publish(
    ctx: &FetchContext<'_>,
    blob: &SingleBlob<'_>,
) -> Result<PathBuf, TransportError> {
    let stage_path = prepare_export_staging_path(blob.out_dir, blob.hash)?;
    let _cleanup = TempFileCleanup(stage_path.clone());
    let exported = export_blob(ctx, blob.hash, &stage_path).await?;
    if exported != blob.size {
        return Err(TransportError::Safety(SafetyError::SizeMismatch {
            expected: blob.size,
            actual: exported,
        }));
    }
    publish_staged_file(
        &stage_path,
        blob.out_dir,
        blob.safe_rel,
        exported,
        *blob.hash.as_bytes(),
    )
    .await
}

fn discard_partial(out_dir: &Path, hash: Hash) -> Result<(), TransportError> {
    let partial = out_dir
        .join(".arc-tmp")
        .join(format!("{}.partial", hash.to_hex()));
    if let Ok(meta) = fs::symlink_metadata(&partial) {
        if meta.file_type().is_symlink() {
            return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
                path: partial,
            }));
        }
        let _ = fs::remove_file(&partial);
    }
    Ok(())
}
