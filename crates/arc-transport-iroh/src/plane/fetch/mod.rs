//! Receiver-side ticket and offer fetching with selective `HashSeq` download,
//! preflight verification, local dedup, and parallel export.

mod manifest;
mod offer;
mod single;
mod ticket;

use std::path::{Path, PathBuf};

use arc_core::{FetchResult, ProgressFn};
use arc_storage::{ArcStore, HistoryFile};
use iroh::Endpoint;
use iroh_blobs::{
    Hash,
    api::{Store, downloader::Downloader},
    format::collection::Collection,
    store::fs::FsStore,
};

use super::export::blob_size;
use super::send::delete_tags_for_hash;
use crate::error::TransportError;
use crate::telemetry::TelemetryCache;
use crate::throttle::BandwidthLimiter;

pub(crate) use manifest::fetch_collection_manifest_blobs;
pub(crate) use offer::fetch_offer_blobs;
pub(crate) use ticket::fetch_by_ticket_blobs;

/// Maximum `HashSeq` blob size loaded into memory for metadata inspection (`16 MiB` ≈ 524k entries).
pub(super) const MAX_HASH_SEQ_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) struct FetchContext<'a> {
    pub(crate) endpoint: &'a Endpoint,
    pub(crate) recv_store: &'a FsStore,
    pub(crate) downloader: &'a Downloader,
    pub(crate) history_store: Option<&'a ArcStore>,
    pub(crate) telemetry: &'a TelemetryCache,
    pub(crate) download_limiter: &'a BandwidthLimiter,
    pub(crate) download_limit_override_bps: Option<u64>,
    pub(crate) progress: ProgressFn<'a>,
}

/// One single-file download request.
pub(super) struct SingleBlob<'a> {
    pub(super) peer_id: iroh::EndpointId,
    pub(super) hash: Hash,
    pub(super) size: u64,
    pub(super) file_allowance: u64,
    pub(super) out_dir: &'a Path,
    pub(super) safe_rel: &'a Path,
}

pub(super) fn fetch_result(
    root_hash: [u8; 32],
    out_dir: PathBuf,
    files: Vec<HistoryFile>,
) -> FetchResult {
    FetchResult {
        root_hash,
        out_dir,
        files_received: u64::try_from(files.len()).unwrap_or(u64::MAX),
        bytes_received: files.iter().fold(0, |sum, f| sum.saturating_add(f.size)),
        files,
    }
}

pub(super) async fn load_collection(
    ctx: &FetchContext<'_>,
    root_hash: Hash,
) -> Result<Collection, TransportError> {
    let store: &Store = ctx.recv_store;
    Collection::load(root_hash, store)
        .await
        .map_err(|e| TransportError::Blobs(format!("failed to load collection: {e}")))
}

/// Inspects a downloaded raw `HashSeq` blob at `root_hash` and extracts `(meta_hash, child_count)`.
///
/// Returns `Ok(None)` when the blob's length is not a valid collection `HashSeq` (must be a
/// non-empty multiple of 32 bytes with at least 2 hashes: metadata + 1 child).
pub(super) async fn extract_collection_meta_hash(
    ctx: &FetchContext<'_>,
    root_hash: Hash,
) -> Result<Option<(Hash, u64)>, TransportError> {
    let raw_len = blob_size(ctx, root_hash).await?;
    if raw_len < 64 || raw_len.checked_rem(32) != Some(0) || raw_len > MAX_HASH_SEQ_BYTES {
        return Ok(None);
    }
    let bytes = ctx
        .recv_store
        .blobs()
        .get_bytes(root_hash)
        .await
        .map_err(|e| TransportError::Blobs(format!("failed to read HashSeq bytes: {e}")))?;
    let Some(first) = bytes.get(..32) else {
        return Ok(None);
    };
    let Ok(meta_bytes) = <[u8; 32]>::try_from(first) else {
        return Ok(None);
    };
    let child_count = raw_len.checked_div(32).unwrap_or(0).saturating_sub(1);
    Ok(Some((Hash::from_bytes(meta_bytes), child_count)))
}

/// Best-effort cleanup of any persistent tags for `root_hash` in `recv_store` after publish
/// so `iroh-blobs` GC can reclaim receive-side storage.
pub(super) async fn cleanup_recv_tags(ctx: &FetchContext<'_>, root_hash: Hash) {
    let _ = delete_tags_for_hash(ctx.recv_store, *root_hash.as_bytes()).await;
}
