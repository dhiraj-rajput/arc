//! Receiver-side ticket and offer fetching with preflight, fallback and refetch.

use super::export::{
    export_collection, publish_staged_file, try_local_dedup_into, try_recover_or_clean_partial,
};
use super::paths::{ensure_abs_dir, prepare_export_staging_path, sanitize_safe_rel_path};
use super::{
    ArcStore, Collection, Downloader, Endpoint, EndpointId, ExportMode, ExportOptions, FetchResult,
    FsStore, Hash, HashAndFormat, OfferSummary, Path, PathBuf, SafetyError, Shuffled, Store,
    TelemetryCache, TempFileCleanup, Ticket, TransportError, fs, path_telemetry,
    record_endpoint_telemetry, warn,
};

pub(crate) struct FetchContext<'a> {
    pub(crate) endpoint: &'a Endpoint,
    pub(crate) recv_store: &'a FsStore,
    pub(crate) downloader: &'a Downloader,
    pub(crate) history_store: Option<&'a ArcStore>,
    pub(crate) telemetry: &'a TelemetryCache,
}

/// Fetches a share [`Ticket`] from the sender peer and writes verified sanitized file(s) into `out_dir`.
pub(crate) async fn fetch_by_ticket_blobs(
    ctx: &FetchContext<'_>,
    ticket: Ticket,
    out_dir: PathBuf,
) -> Result<FetchResult, TransportError> {
    let abs_out_dir = ensure_abs_dir(&out_dir)?;
    let peer_id = iroh::EndpointId::from_bytes(&ticket.endpoint_id)
        .map_err(|e| TransportError::Endpoint(format!("invalid ticket endpoint id: {e}")))?;
    let root_hash = Hash::from_bytes(ticket.root_hash);
    let safe_rel = sanitize_safe_rel_path(&ticket.file_name)?;

    if let Some((files_received, bytes_received)) =
        try_single_preflight(ctx, root_hash, &abs_out_dir, &safe_rel, ticket.total_bytes).await?
    {
        return Ok(FetchResult {
            root_hash: ticket.root_hash,
            out_dir,
            files_received,
            bytes_received,
        });
    }

    ctx.downloader
        .download(HashAndFormat::raw(root_hash), Shuffled::new(vec![peer_id]))
        .await
        .map_err(|e| TransportError::Blobs(format!("download failed: {e}")))?;

    record_peer_route(ctx.endpoint, peer_id, ticket.endpoint_id, ctx.telemetry).await;

    let stage_path = prepare_export_staging_path(&abs_out_dir, root_hash)?;
    let stage_cleanup = TempFileCleanup(stage_path.clone());

    let exported_bytes = ctx
        .recv_store
        .blobs()
        .export_with_opts(ExportOptions {
            hash: root_hash,
            mode: ExportMode::Copy,
            target: stage_path.clone(),
        })
        .finish()
        .await
        .map_err(|e| TransportError::Blobs(format!("export failed: {e}")))?;

    if exported_bytes == ticket.total_bytes {
        publish_or_refetch_single(
            ctx,
            peer_id,
            &stage_path,
            &abs_out_dir,
            &safe_rel,
            exported_bytes,
            ticket.root_hash,
        )
        .await?;
        return Ok(FetchResult {
            root_hash: ticket.root_hash,
            out_dir,
            files_received: 1,
            bytes_received: exported_bytes,
        });
    }

    // If size differs, check whether the root hash actually denotes a multi-file `Collection`.
    drop(stage_cleanup);
    let _ = fs::remove_file(&stage_path);

    if let Some((files_received, bytes_received)) =
        try_fetch_collection_fallback(ctx, peer_id, root_hash, &abs_out_dir).await?
    {
        return Ok(FetchResult {
            root_hash: ticket.root_hash,
            out_dir,
            files_received,
            bytes_received,
        });
    }

    Err(TransportError::Safety(SafetyError::SizeMismatch {
        expected: ticket.total_bytes,
        actual: exported_bytes,
    }))
}

/// Fetches an accepted peer offer and writes verified sanitized file(s) into `out_dir`.
pub(crate) async fn fetch_offer_blobs(
    ctx: &FetchContext<'_>,
    peer: EndpointId,
    summary: OfferSummary,
    selection: Option<Vec<usize>>,
    out_dir: PathBuf,
) -> Result<FetchResult, TransportError> {
    let abs_out_dir = ensure_abs_dir(&out_dir)?;
    let peer_id = iroh::EndpointId::from_bytes(&peer)
        .map_err(|e| TransportError::Endpoint(format!("invalid peer endpoint id: {e}")))?;
    let root_hash = Hash::from_bytes(summary.root_hash);

    if summary.file_count <= 1 && selection.is_none() {
        let raw_name = summary.top_names.first().map_or("arc-file", String::as_str);
        let safe_rel = sanitize_safe_rel_path(raw_name)?;
        let (files_received, bytes_received) = fetch_single_offer_blob(
            ctx,
            peer,
            peer_id,
            root_hash,
            &abs_out_dir,
            &safe_rel,
            summary.total_bytes,
        )
        .await?;
        return Ok(FetchResult {
            root_hash: summary.root_hash,
            out_dir,
            files_received,
            bytes_received,
        });
    }

    ctx.downloader
        .download(
            HashAndFormat::hash_seq(root_hash),
            Shuffled::new(vec![peer_id]),
        )
        .await
        .map_err(|e| TransportError::Blobs(format!("collection download failed: {e}")))?;

    record_peer_route(ctx.endpoint, peer_id, peer, ctx.telemetry).await;

    let store_ref: &Store = ctx.recv_store;
    let collection = Collection::load(root_hash, store_ref)
        .await
        .map_err(|e| TransportError::Blobs(format!("failed to load collection: {e}")))?;

    let (files_received, bytes_received) = export_collection(
        ctx,
        peer_id,
        &collection,
        selection.as_deref(),
        &abs_out_dir,
    )
    .await?;

    Ok(FetchResult {
        root_hash: summary.root_hash,
        out_dir,
        files_received,
        bytes_received,
    })
}

pub(super) async fn try_single_preflight(
    ctx: &FetchContext<'_>,
    root_hash: Hash,
    abs_out_dir: &Path,
    safe_rel: &Path,
    expected_bytes: u64,
) -> Result<Option<(u64, u64)>, TransportError> {
    if let Some((_, bytes)) = try_local_dedup_into(
        ctx.history_store,
        root_hash,
        Some(expected_bytes),
        abs_out_dir,
        safe_rel,
    )
    .await?
    {
        return Ok(Some((1, bytes)));
    }

    if let Some(_published) =
        try_recover_or_clean_partial(abs_out_dir, safe_rel, expected_bytes, *root_hash.as_bytes())
            .await?
    {
        return Ok(Some((1, expected_bytes)));
    }

    Ok(None)
}

pub(super) async fn publish_or_refetch_single(
    ctx: &FetchContext<'_>,
    peer_id: iroh::EndpointId,
    stage_path: &Path,
    abs_out_dir: &Path,
    safe_rel: &Path,
    expected_bytes: u64,
    expected_hash: [u8; 32],
) -> Result<PathBuf, TransportError> {
    match publish_staged_file(
        stage_path,
        abs_out_dir,
        safe_rel,
        expected_bytes,
        expected_hash,
    )
    .await
    {
        Ok(path) => Ok(path),
        Err(TransportError::Safety(
            SafetyError::HashMismatch { .. } | SafetyError::SizeMismatch { .. },
        )) => {
            warn!(hash = %Hash::from_bytes(expected_hash), "staged blob mismatch; re-fetching verified bytes");
            refetch_and_publish_single(
                ctx.recv_store,
                ctx.downloader,
                peer_id,
                Hash::from_bytes(expected_hash),
                expected_bytes,
                abs_out_dir,
                safe_rel,
            )
            .await
        }
        Err(err) => Err(err),
    }
}

pub(super) async fn try_fetch_collection_fallback(
    ctx: &FetchContext<'_>,
    peer_id: iroh::EndpointId,
    root_hash: Hash,
    abs_out_dir: &Path,
) -> Result<Option<(u64, u64)>, TransportError> {
    if ctx
        .downloader
        .download(
            HashAndFormat::hash_seq(root_hash),
            Shuffled::new(vec![peer_id]),
        )
        .await
        .is_err()
    {
        return Ok(None);
    }

    let store_ref: &Store = ctx.recv_store;
    let Ok(collection) = Collection::load(root_hash, store_ref).await else {
        return Ok(None);
    };
    let res = export_collection(ctx, peer_id, &collection, None, abs_out_dir).await?;
    Ok(Some(res))
}

pub(super) async fn fetch_single_offer_blob(
    ctx: &FetchContext<'_>,
    peer: EndpointId,
    peer_id: iroh::EndpointId,
    root_hash: Hash,
    abs_out_dir: &Path,
    safe_rel: &Path,
    expected_bytes: u64,
) -> Result<(u64, u64), TransportError> {
    if let Some(preflight) =
        try_single_preflight(ctx, root_hash, abs_out_dir, safe_rel, expected_bytes).await?
    {
        return Ok(preflight);
    }

    ctx.downloader
        .download(HashAndFormat::raw(root_hash), Shuffled::new(vec![peer_id]))
        .await
        .map_err(|e| TransportError::Blobs(format!("download failed: {e}")))?;

    record_peer_route(ctx.endpoint, peer_id, peer, ctx.telemetry).await;

    let stage_path = prepare_export_staging_path(abs_out_dir, root_hash)?;
    let _cleanup = TempFileCleanup(stage_path.clone());

    let exported_bytes = ctx
        .recv_store
        .blobs()
        .export_with_opts(ExportOptions {
            hash: root_hash,
            mode: ExportMode::Copy,
            target: stage_path.clone(),
        })
        .finish()
        .await
        .map_err(|e| TransportError::Blobs(format!("export failed: {e}")))?;

    if exported_bytes != expected_bytes {
        let _ = fs::remove_file(&stage_path);
        refetch_and_publish_single(
            ctx.recv_store,
            ctx.downloader,
            peer_id,
            root_hash,
            expected_bytes,
            abs_out_dir,
            safe_rel,
        )
        .await?;
        return Ok((1, expected_bytes));
    }

    publish_or_refetch_single(
        ctx,
        peer_id,
        &stage_path,
        abs_out_dir,
        safe_rel,
        exported_bytes,
        *root_hash.as_bytes(),
    )
    .await?;

    Ok((1, exported_bytes))
}

pub(super) async fn record_peer_route(
    endpoint: &Endpoint,
    peer_id: iroh::EndpointId,
    peer_bytes: EndpointId,
    telemetry: &TelemetryCache,
) {
    if let Some(tel) = path_telemetry(endpoint, peer_id).await {
        record_endpoint_telemetry(telemetry, peer_bytes, tel);
    }
}

pub(super) async fn refetch_and_publish_single(
    recv_store: &FsStore,
    downloader: &Downloader,
    peer_id: iroh::EndpointId,
    root_hash: Hash,
    expected_bytes: u64,
    abs_out_dir: &Path,
    safe_rel: &Path,
) -> Result<PathBuf, TransportError> {
    let partial_path = abs_out_dir
        .join(".arc-tmp")
        .join(format!("{}.partial", root_hash.to_hex()));
    if let Ok(meta) = fs::symlink_metadata(&partial_path) {
        if meta.file_type().is_symlink() {
            return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
                path: partial_path,
            }));
        }
        let _ = fs::remove_file(&partial_path);
    }

    downloader
        .download(HashAndFormat::raw(root_hash), Shuffled::new(vec![peer_id]))
        .await
        .map_err(|e| TransportError::Blobs(format!("re-fetch download failed: {e}")))?;

    let stage_path = prepare_export_staging_path(abs_out_dir, root_hash)?;
    let _cleanup = TempFileCleanup(stage_path.clone());

    let exported_bytes = recv_store
        .blobs()
        .export_with_opts(ExportOptions {
            hash: root_hash,
            mode: ExportMode::Copy,
            target: stage_path.clone(),
        })
        .finish()
        .await
        .map_err(|e| TransportError::Blobs(format!("re-fetch export failed: {e}")))?;

    if exported_bytes != expected_bytes {
        return Err(TransportError::Safety(SafetyError::SizeMismatch {
            expected: expected_bytes,
            actual: exported_bytes,
        }));
    }

    publish_staged_file(
        &stage_path,
        abs_out_dir,
        safe_rel,
        exported_bytes,
        *root_hash.as_bytes(),
    )
    .await
}
