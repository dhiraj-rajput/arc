//! Share-ticket fetching (`arc1_...`) with unambiguous single-blob vs collection resolution,
//! scalable metadata allowance, and strict `sum(file_sizes) == ticket.total_bytes` checks.

use std::path::PathBuf;

use arc_core::FetchResult;
use arc_proto::Ticket;
use arc_safety::SafetyError;
use arc_storage::HistoryFile;
use iroh_blobs::{Hash, HashAndFormat};

use super::single::export_and_publish_already_downloaded;
use super::{
    FetchContext, MAX_HASH_SEQ_BYTES, SingleBlob, cleanup_recv_tags, extract_collection_meta_hash,
    fetch_result, load_collection,
};
use crate::error::TransportError;
use crate::plane::download::{BASE_SLACK_BYTES, download_cap, download_capped};
use crate::plane::export::{
    blob_size, export_collection, try_local_dedup_into, try_recover_or_clean_partial,
};
use crate::plane::paths::{ensure_abs_dir, sanitize_safe_rel_path};
use crate::plane::publish::lock_content;
use crate::plane::staging::StagingSession;

/// Fetches a share [`Ticket`] from the sender peer and writes verified sanitized file(s) into `out_dir`.
pub(crate) async fn fetch_by_ticket_blobs(
    ctx: &FetchContext<'_>,
    ticket: Ticket,
    out_dir: PathBuf,
) -> Result<FetchResult, TransportError> {
    let abs_out_dir = ensure_abs_dir(&out_dir)?;
    let _staging = StagingSession::begin(&abs_out_dir);
    let peer_id = iroh::EndpointId::from_bytes(&ticket.endpoint_id)
        .map_err(|e| TransportError::Endpoint(format!("invalid ticket endpoint id: {e}")))?;
    let safe_rel = sanitize_safe_rel_path(&ticket.file_name)?;
    let root_hash = Hash::from_bytes(ticket.root_hash);

    // Fast path: local dedup or intact `.partial` file already matches the single-file root hash.
    {
        let _lock = lock_content(&abs_out_dir, ticket.root_hash).await;
        if let Some(file) = try_local_dedup_into(
            ctx.history_store,
            root_hash,
            Some(ticket.total_bytes),
            &abs_out_dir,
            &safe_rel,
        )
        .await?
        {
            return Ok(fetch_result(ticket.root_hash, out_dir, vec![file]));
        }
        if let Some(path) = try_recover_or_clean_partial(
            &abs_out_dir,
            &safe_rel,
            ticket.total_bytes,
            ticket.root_hash,
        )
        .await?
        {
            let file = HistoryFile {
                path,
                size: ticket.total_bytes,
                blake3: ticket.root_hash,
            };
            return Ok(fetch_result(ticket.root_hash, out_dir, vec![file]));
        }
    }

    let blob = SingleBlob {
        peer_id,
        hash: root_hash,
        size: ticket.total_bytes,
        file_allowance: 1,
        out_dir: &abs_out_dir,
        safe_rel: &safe_rel,
    };

    // Download the raw root blob once; allow enough room for either the declared single file
    // or a large `HashSeq` manifest (up to `MAX_HASH_SEQ_BYTES`).
    let root_cap = ticket
        .total_bytes
        .max(MAX_HASH_SEQ_BYTES)
        .saturating_add(BASE_SLACK_BYTES);
    download_capped(ctx, HashAndFormat::raw(root_hash), peer_id, root_cap).await?;

    // Disambiguate collection vs single blob BEFORE trusting `raw_len == ticket.total_bytes`,
    // preventing a collection whose `HashSeq` length happens to equal `ticket.total_bytes` from
    // being written as raw binary garbage.
    if let Some(files) = try_fetch_ticket_collection(ctx, &blob).await? {
        cleanup_recv_tags(ctx, root_hash).await;
        return Ok(fetch_result(ticket.root_hash, out_dir, files));
    }

    let raw_len = blob_size(ctx, root_hash).await?;
    if raw_len != ticket.total_bytes {
        return Err(TransportError::Safety(SafetyError::SizeMismatch {
            expected: ticket.total_bytes,
            actual: raw_len,
        }));
    }

    let file = export_and_publish_already_downloaded(ctx, &blob).await?;
    Ok(fetch_result(ticket.root_hash, out_dir, vec![file]))
}

async fn try_fetch_ticket_collection(
    ctx: &FetchContext<'_>,
    blob: &SingleBlob<'_>,
) -> Result<Option<Vec<HistoryFile>>, TransportError> {
    let Some((meta_hash, entry_count)) = extract_collection_meta_hash(ctx, blob.hash).await? else {
        return Ok(None);
    };

    // Download only the collection metadata blob first to verify whether `blob.hash` is a real
    // `Collection`, scaling metadata slack cleanly with `entry_count` (beyond any fixed 4096 cap).
    let meta_cap = download_cap(0, entry_count.saturating_add(1));
    if download_capped(ctx, HashAndFormat::raw(meta_hash), blob.peer_id, meta_cap)
        .await
        .is_err()
    {
        return Ok(None);
    }

    let Ok(collection) = load_collection(ctx, blob.hash).await else {
        return Ok(None);
    };

    let col_cap = download_cap(blob.size, entry_count.saturating_add(1));
    let used = download_capped(
        ctx,
        HashAndFormat::hash_seq(blob.hash),
        blob.peer_id,
        col_cap,
    )
    .await?;

    // Enforce that the sum of non-directory file sizes matches `ticket.total_bytes`.
    let mut sum_bytes = 0u64;
    for (name, hash) in collection.iter() {
        if name.ends_with('/') {
            continue;
        }
        sum_bytes = sum_bytes.saturating_add(blob_size(ctx, *hash).await?);
    }
    if sum_bytes != blob.size {
        return Err(TransportError::Safety(SafetyError::SizeMismatch {
            expected: blob.size,
            actual: sum_bytes,
        }));
    }

    let remaining_cap = col_cap.saturating_sub(used).max(BASE_SLACK_BYTES);
    export_collection(
        ctx,
        blob.peer_id,
        &collection,
        None,
        blob.out_dir,
        remaining_cap,
    )
    .await
    .map(Some)
}
