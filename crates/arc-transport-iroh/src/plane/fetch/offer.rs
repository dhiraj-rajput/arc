//! Accepted peer offer fetching with true selective `HashSeq` downloads.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use arc_core::{DISPLAY_WIDTH_CAP, EndpointId, FetchResult};
use arc_proto::{MAX_TOP_NAMES, OfferSummary};
use arc_safety::{SafetyError, sanitize_display};
use iroh_blobs::{Hash, HashAndFormat, format::collection::Collection};
use n0_future::{FuturesUnordered, StreamExt};
use tokio::sync::Semaphore;

use super::single::fetch_single_blob;
use super::{
    FetchContext, SingleBlob, cleanup_recv_tags, extract_collection_meta_hash, fetch_result,
    load_collection,
};
use crate::error::TransportError;
use crate::plane::download::{
    BASE_SLACK_BYTES, download_cap, download_capped, download_capped_shared,
};
use crate::plane::export::{blob_size, export_collection};
use crate::plane::paths::{ensure_abs_dir, sanitize_safe_rel_path};
use crate::plane::staging::StagingSession;

/// Maximum concurrent child blob downloads when performing selective `HashSeq` fetch.
const MAX_CONCURRENT_SELECTIVE_DOWNLOADS: usize = 8;

/// Fetches an accepted peer offer and writes verified sanitized file(s) into `out_dir`.
pub(crate) async fn fetch_offer_blobs(
    ctx: &FetchContext<'_>,
    peer: EndpointId,
    summary: OfferSummary,
    selection: Option<Vec<usize>>,
    out_dir: PathBuf,
) -> Result<FetchResult, TransportError> {
    // Handle empty selection immediately without attempting `HashSeq` load on a 1-file offer.
    if selection.as_deref().is_some_and(<[usize]>::is_empty) {
        return Ok(fetch_result(summary.root_hash, out_dir, Vec::new()));
    }

    let abs_out_dir = ensure_abs_dir(&out_dir)?;
    let _staging = StagingSession::begin(&abs_out_dir);
    let peer_id = iroh::EndpointId::from_bytes(&peer)
        .map_err(|e| TransportError::Endpoint(format!("invalid peer endpoint id: {e}")))?;
    let root_hash = Hash::from_bytes(summary.root_hash);
    let whole_single = selection.as_deref().is_none_or(|s| s == [0]);

    if summary.file_count <= 1 && whole_single {
        let raw_name = summary.top_names.first().map_or("arc-file", String::as_str);
        let safe_rel = sanitize_safe_rel_path(raw_name)?;
        let blob = SingleBlob {
            peer_id,
            hash: root_hash,
            size: summary.total_bytes,
            file_allowance: 1,
            out_dir: &abs_out_dir,
            safe_rel: &safe_rel,
        };
        match fetch_single_blob(ctx, &blob).await {
            Ok(file) => return Ok(fetch_result(summary.root_hash, out_dir, vec![file])),
            // A 1-file share that also contains empty directories is encoded as a `Collection`.
            Err(TransportError::Safety(SafetyError::SizeMismatch { .. })) => {}
            Err(err) => return Err(err),
        }
    }

    if let Some(selected_indices) = selection.as_deref() {
        return fetch_selective_offer(
            ctx,
            peer_id,
            &summary,
            root_hash,
            selected_indices,
            out_dir,
            &abs_out_dir,
        )
        .await;
    }

    let cap = download_cap(summary.total_bytes, summary.file_count);
    let used = download_capped(ctx, HashAndFormat::hash_seq(root_hash), peer_id, cap).await?;

    let collection = load_collection(ctx, root_hash).await?;
    check_collection_matches_offer(ctx, &collection, &summary).await?;

    let remaining_cap = cap.saturating_sub(used).max(BASE_SLACK_BYTES);
    let files =
        export_collection(ctx, peer_id, &collection, None, &abs_out_dir, remaining_cap).await?;
    cleanup_recv_tags(ctx, root_hash).await;

    Ok(fetch_result(summary.root_hash, out_dir, files))
}

/// True selective `HashSeq` download: downloads ONLY the `HashSeq` + collection metadata blob
/// first, validates the manifest, and then fetches ONLY the selected child blobs concurrently.
async fn fetch_selective_offer(
    ctx: &FetchContext<'_>,
    peer_id: iroh::EndpointId,
    summary: &OfferSummary,
    root_hash: Hash,
    selected_indices: &[usize],
    out_dir: PathBuf,
    abs_out_dir: &std::path::Path,
) -> Result<FetchResult, TransportError> {
    let meta_cap = download_cap(0, summary.file_count.saturating_add(1));
    download_capped(ctx, HashAndFormat::raw(root_hash), peer_id, meta_cap).await?;

    let (meta_hash, entry_count) = extract_collection_meta_hash(ctx, root_hash)
        .await?
        .ok_or_else(|| {
            TransportError::Blobs("offer root hash is not a valid collection HashSeq".to_owned())
        })?;
    download_capped(
        ctx,
        HashAndFormat::raw(meta_hash),
        peer_id,
        download_cap(0, entry_count.saturating_add(1)),
    )
    .await?;

    let collection = load_collection(ctx, root_hash).await?;
    check_collection_metadata_matches_offer(&collection, summary)?;

    if let Some(bad) = selected_indices
        .iter()
        .find(|idx| **idx >= collection.len())
    {
        return Err(TransportError::Blobs(format!(
            "selection index {bad} is out of range"
        )));
    }

    let selected_set: HashSet<usize> = selected_indices.iter().copied().collect();
    let mut selected_hashes = Vec::new();
    let mut seen_hashes = HashSet::new();
    let mut selected_regular_count = 0usize;
    let mut total_regular_count = 0usize;

    for (idx, (name, blob_hash)) in collection.iter().enumerate() {
        if name.ends_with('/') {
            continue;
        }
        total_regular_count = total_regular_count.saturating_add(1);
        if selected_set.contains(&idx) {
            selected_regular_count = selected_regular_count.saturating_add(1);
            if seen_hashes.insert(*blob_hash) {
                selected_hashes.push(*blob_hash);
            }
        }
    }

    let sel_count_u64 = u64::try_from(selected_hashes.len()).unwrap_or(u64::MAX);
    let sel_cap = download_cap(summary.total_bytes, sel_count_u64);
    let cumulative = Arc::new(AtomicU64::new(0));
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_SELECTIVE_DOWNLOADS));
    let mut in_flight = FuturesUnordered::new();

    for blob_hash in selected_hashes {
        while in_flight.len() >= MAX_CONCURRENT_SELECTIVE_DOWNLOADS {
            let _ = in_flight.next().await.ok_or_else(|| {
                TransportError::Blobs("selective download queue unexpectedly empty".to_owned())
            })??;
        }
        let sem = Arc::clone(&semaphore);
        let budget = Arc::clone(&cumulative);
        in_flight.push(async move {
            let _permit = sem
                .acquire_owned()
                .await
                .map_err(|e| TransportError::Blobs(format!("download semaphore closed: {e}")))?;
            download_capped_shared(
                ctx,
                HashAndFormat::raw(blob_hash),
                peer_id,
                &budget,
                sel_cap,
            )
            .await
        });
    }
    while let Some(res) = in_flight.next().await {
        let _ = res?;
    }

    // Verify selected payload sizes do not exceed declared total (and match if all files selected).
    let mut selected_total = 0u64;
    for (idx, (name, blob_hash)) in collection.iter().enumerate() {
        if !name.ends_with('/') && selected_set.contains(&idx) {
            selected_total = selected_total.saturating_add(blob_size(ctx, *blob_hash).await?);
        }
    }
    if selected_total > summary.total_bytes
        || (selected_regular_count == total_regular_count && selected_total != summary.total_bytes)
    {
        return Err(TransportError::Blobs(
            "served content does not match the offer: total size".to_owned(),
        ));
    }

    let used = cumulative.load(Ordering::Relaxed);
    let remaining_cap = sel_cap.saturating_sub(used).max(BASE_SLACK_BYTES);
    let files = export_collection(
        ctx,
        peer_id,
        &collection,
        Some(selected_indices),
        abs_out_dir,
        remaining_cap,
    )
    .await?;
    cleanup_recv_tags(ctx, root_hash).await;

    Ok(fetch_result(summary.root_hash, out_dir, files))
}

fn check_collection_metadata_matches_offer(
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

/// Refuses content that differs from what the user was asked to accept: file count, total
/// size and, when the offer listed every file, the names.
async fn check_collection_matches_offer(
    ctx: &FetchContext<'_>,
    collection: &Collection,
    summary: &OfferSummary,
) -> Result<(), TransportError> {
    check_collection_metadata_matches_offer(collection, summary)?;
    let mut total: u64 = 0;
    for (name, hash) in collection.iter() {
        if !name.ends_with('/') {
            total = total.saturating_add(blob_size(ctx, *hash).await?);
        }
    }
    if total != summary.total_bytes {
        return Err(TransportError::Blobs(
            "served content does not match the offer: total size".to_owned(),
        ));
    }
    Ok(())
}
