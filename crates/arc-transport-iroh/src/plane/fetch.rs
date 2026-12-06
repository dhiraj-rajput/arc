//! Receiver-side ticket and offer fetching with preflight, fallback and refetch.

use std::fs;
use std::path::{Path, PathBuf};

use arc_core::{DISPLAY_WIDTH_CAP, EndpointId, FetchResult};
use arc_proto::{MAX_TOP_NAMES, OfferSummary, Ticket};
use arc_safety::{SafetyError, sanitize_display};
use arc_storage::{ArcStore, HistoryFile};
use iroh::Endpoint;
use iroh_blobs::{
    Hash, HashAndFormat,
    api::{Store, downloader::Downloader},
    format::collection::Collection,
    store::fs::FsStore,
};
use tracing::warn;

use super::TempFileCleanup;
use super::download::{download_cap, download_capped};
use super::export::{
    blob_size, export_blob, export_collection, try_local_dedup_into, try_recover_or_clean_partial,
};
use super::paths::{ensure_abs_dir, prepare_export_staging_path, sanitize_safe_rel_path};
use super::publish::{lock_content, publish_staged_file};
use super::staging::StagingSession;
use crate::error::TransportError;
use crate::path_telemetry::{TelemetryCache, path_telemetry, record_endpoint_telemetry};

/// Number of files a ticket is assumed to reference at most; tickets do not declare a count.
const TICKET_FILE_ALLOWANCE: u64 = 4096;

pub(crate) struct FetchContext<'a> {
    pub(crate) endpoint: &'a Endpoint,
    pub(crate) recv_store: &'a FsStore,
    pub(crate) downloader: &'a Downloader,
    pub(crate) history_store: Option<&'a ArcStore>,
    pub(crate) telemetry: &'a TelemetryCache,
}

/// One single-file download request.
struct SingleBlob<'a> {
    peer: EndpointId,
    peer_id: iroh::EndpointId,
    hash: Hash,
    size: u64,
    file_allowance: u64,
    out_dir: &'a Path,
    safe_rel: &'a Path,
}

fn fetch_result(root_hash: [u8; 32], out_dir: PathBuf, files: Vec<HistoryFile>) -> FetchResult {
    FetchResult {
        root_hash,
        out_dir,
        files_received: u64::try_from(files.len()).unwrap_or(u64::MAX),
        bytes_received: files.iter().fold(0, |sum, f| sum.saturating_add(f.size)),
        files,
    }
}

/// Fetches a share [`Ticket`] from the sender peer and writes verified sanitized file(s) into `out_dir`.
pub(crate) async fn fetch_by_ticket_blobs(
    ctx: &FetchContext<'_>,
    ticket: Ticket,
    out_dir: PathBuf,
) -> Result<FetchResult, TransportError> {
    let _staging = StagingSession::begin();
    let abs_out_dir = ensure_abs_dir(&out_dir)?;
    let peer_id = iroh::EndpointId::from_bytes(&ticket.endpoint_id)
        .map_err(|e| TransportError::Endpoint(format!("invalid ticket endpoint id: {e}")))?;
    let safe_rel = sanitize_safe_rel_path(&ticket.file_name)?;
    let blob = SingleBlob {
        peer: ticket.endpoint_id,
        peer_id,
        hash: Hash::from_bytes(ticket.root_hash),
        size: ticket.total_bytes,
        file_allowance: TICKET_FILE_ALLOWANCE,
        out_dir: &abs_out_dir,
        safe_rel: &safe_rel,
    };

    // A ticket does not say whether its hash names one file or a collection: try the file
    // first and fall back to the collection when the size does not match.
    let files = match fetch_single_blob(ctx, &blob).await {
        Ok(file) => vec![file],
        Err(TransportError::Safety(SafetyError::SizeMismatch { expected, actual })) => {
            let Some(files) = try_fetch_collection(ctx, &blob).await? else {
                return Err(TransportError::Safety(SafetyError::SizeMismatch {
                    expected,
                    actual,
                }));
            };
            files
        }
        Err(err) => return Err(err),
    };

    Ok(fetch_result(ticket.root_hash, out_dir, files))
}

/// Fetches an accepted peer offer and writes verified sanitized file(s) into `out_dir`.
pub(crate) async fn fetch_offer_blobs(
    ctx: &FetchContext<'_>,
    peer: EndpointId,
    summary: OfferSummary,
    selection: Option<Vec<usize>>,
    out_dir: PathBuf,
) -> Result<FetchResult, TransportError> {
    let _staging = StagingSession::begin();
    let abs_out_dir = ensure_abs_dir(&out_dir)?;
    let peer_id = iroh::EndpointId::from_bytes(&peer)
        .map_err(|e| TransportError::Endpoint(format!("invalid peer endpoint id: {e}")))?;
    let root_hash = Hash::from_bytes(summary.root_hash);
    let whole_single = selection.as_deref().is_none_or(|s| s == [0]);

    if summary.file_count <= 1 && whole_single {
        let raw_name = summary.top_names.first().map_or("arc-file", String::as_str);
        let safe_rel = sanitize_safe_rel_path(raw_name)?;
        let blob = SingleBlob {
            peer,
            peer_id,
            hash: root_hash,
            size: summary.total_bytes,
            file_allowance: 1,
            out_dir: &abs_out_dir,
            safe_rel: &safe_rel,
        };
        let file = fetch_single_blob(ctx, &blob).await?;
        return Ok(fetch_result(summary.root_hash, out_dir, vec![file]));
    }

    download_capped(
        ctx.downloader,
        HashAndFormat::hash_seq(root_hash),
        peer_id,
        download_cap(summary.total_bytes, summary.file_count),
    )
    .await?;

    record_peer_route(ctx.endpoint, peer_id, peer, ctx.telemetry).await;

    let collection = load_collection(ctx, root_hash).await?;
    check_collection_matches_offer(ctx, &collection, &summary).await?;
    if let Some(bad) = selection
        .iter()
        .flatten()
        .find(|idx| **idx >= collection.len())
    {
        return Err(TransportError::Blobs(format!(
            "selection index {bad} is out of range"
        )));
    }

    let files = export_collection(
        ctx,
        peer_id,
        &collection,
        selection.as_deref(),
        &abs_out_dir,
    )
    .await?;

    Ok(fetch_result(summary.root_hash, out_dir, files))
}

async fn load_collection(
    ctx: &FetchContext<'_>,
    root_hash: Hash,
) -> Result<Collection, TransportError> {
    let store: &Store = ctx.recv_store;
    Collection::load(root_hash, store)
        .await
        .map_err(|e| TransportError::Blobs(format!("failed to load collection: {e}")))
}

/// Refuses content that differs from what the user was asked to accept: file count, total
/// size and, when the offer listed every file, the names.
async fn check_collection_matches_offer(
    ctx: &FetchContext<'_>,
    collection: &Collection,
    summary: &OfferSummary,
) -> Result<(), TransportError> {
    let mismatch = |what: &str| {
        TransportError::Blobs(format!("served content does not match the offer: {what}"))
    };
    let files: Vec<_> = collection
        .iter()
        .filter(|(name, _)| !name.ends_with('/'))
        .collect();
    if u64::try_from(files.len()).unwrap_or(u64::MAX) != summary.file_count {
        return Err(mismatch("file count"));
    }
    let mut total: u64 = 0;
    for (_, hash) in &files {
        total = total.saturating_add(blob_size(ctx, *hash).await?);
    }
    if total != summary.total_bytes {
        return Err(mismatch("total size"));
    }
    if files.len() <= MAX_TOP_NAMES
        && !files.iter().all(|(name, _)| {
            summary
                .top_names
                .contains(&sanitize_display(name, DISPLAY_WIDTH_CAP))
        })
    {
        return Err(mismatch("file names"));
    }
    Ok(())
}

async fn try_fetch_collection(
    ctx: &FetchContext<'_>,
    blob: &SingleBlob<'_>,
) -> Result<Option<Vec<HistoryFile>>, TransportError> {
    let content = HashAndFormat::hash_seq(blob.hash);
    let cap = download_cap(blob.size, blob.file_allowance);
    if download_capped(ctx.downloader, content, blob.peer_id, cap)
        .await
        .is_err()
    {
        return Ok(None);
    }
    let Ok(collection) = load_collection(ctx, blob.hash).await else {
        return Ok(None);
    };
    export_collection(ctx, blob.peer_id, &collection, None, blob.out_dir)
        .await
        .map(Some)
}

/// Fetches one raw blob into the destination, reusing local copies where possible and
/// retrying once if the staged bytes fail verification.
async fn fetch_single_blob(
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

    match download_and_publish(ctx, blob).await {
        Err(TransportError::Safety(SafetyError::HashMismatch { .. })) => {
            warn!(hash = %blob.hash, "staged blob mismatch; re-fetching verified bytes");
            discard_partial(blob.out_dir, blob.hash)?;
            download_and_publish(ctx, blob).await.map(published)
        }
        other => other.map(published),
    }
}

async fn download_and_publish(
    ctx: &FetchContext<'_>,
    blob: &SingleBlob<'_>,
) -> Result<PathBuf, TransportError> {
    download_capped(
        ctx.downloader,
        HashAndFormat::raw(blob.hash),
        blob.peer_id,
        download_cap(blob.size, blob.file_allowance),
    )
    .await?;
    record_peer_route(ctx.endpoint, blob.peer_id, blob.peer, ctx.telemetry).await;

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

async fn record_peer_route(
    endpoint: &Endpoint,
    peer_id: iroh::EndpointId,
    peer_bytes: EndpointId,
    telemetry: &TelemetryCache,
) {
    if let Some(tel) = path_telemetry(endpoint, peer_id).await {
        record_endpoint_telemetry(telemetry, peer_bytes, tel);
    }
}
