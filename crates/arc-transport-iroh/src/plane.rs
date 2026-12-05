//! `iroh-blobs` data-plane helpers implementing `Send`, `Get`, `ExportMode::Copy`,
//! bounded concurrent imports, drift/hash caching, local dedup (`D17`–`D18`),
//! resumable corruption recovery (`D05`), path sanitization, and `AtomicReceiverFile`.

use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use arc_core::{EndpointId, FetchResult, PreparedShare};
use arc_proto::{OfferSummary, Ticket};
use arc_safety::{
    AtomicReceiverFile, MAX_COMPONENT_BYTES, ResumableReceiverFile, SafetyError, ScannedFile,
    copy_or_reflink, resolve_collision, sanitize_component, sanitize_display, sanitize_rel_path,
    snapshot_file, verify_unchanged,
};
use arc_storage::{ArcStore, HashCacheEntry, HistoryStatus};
use iroh::Endpoint;
use iroh_blobs::{
    BlobFormat, Hash, HashAndFormat,
    api::{
        Store,
        blobs::{AddPathOptions, ExportOptions},
        downloader::{Downloader, Shuffled},
        proto::{ExportMode, ImportMode},
    },
    format::collection::Collection,
    store::fs::FsStore,
};
use n0_future::{FuturesUnordered, StreamExt};
use tokio::sync::Semaphore;
use tracing::{debug, warn};

use crate::error::TransportError;
use crate::path_telemetry::{TelemetryCache, path_telemetry, record_endpoint_telemetry};

/// Maximum concurrent file imports when staging multi-file selections (`arc-bench` / ADR 0005).
pub const MAX_CONCURRENT_SMALL_IMPORTS: usize = 32;

struct TempFileCleanup(PathBuf);

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Stages scanned sender files in `sender_store` with drift verification (`B11`–`B13`),
/// optional `ArcStore` hash caching, and bounded concurrency (`MAX_CONCURRENT_SMALL_IMPORTS = 32`).
pub(crate) async fn send_file_blobs(
    sender_store: &FsStore,
    hash_store: Option<Arc<ArcStore>>,
    files: Vec<ScannedFile>,
) -> Result<PreparedShare, TransportError> {
    let regular: Vec<ScannedFile> = files.into_iter().filter(|f| !f.is_dir).collect();
    if regular.is_empty() {
        return Err(TransportError::Safety(SafetyError::EmptySelection));
    }

    if regular.len() == 1 {
        let single = &regular[0];
        let tt = stage_single_blob(sender_store, hash_store.as_deref(), &single.abs_path).await?;
        sender_store
            .tags()
            .create(tt.hash_and_format())
            .await
            .map_err(|e| TransportError::Blobs(format!("failed to pin blob tag: {e}")))?;

        let hash = *tt.hash().as_bytes();
        let primary_name = single.rel_path.to_string_lossy().into_owned();
        debug!(hash = %tt.hash(), size = single.size, "staged single blob");
        drop(tt);
        return Ok(PreparedShare {
            root_hash: hash,
            total_bytes: single.size,
            file_count: 1,
            primary_name,
        });
    }

    // Multi-file transfer: import with bounded concurrency (`MAX_CONCURRENT_SMALL_IMPORTS = 32`)
    // and bundle into a persistent `Collection`.
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_SMALL_IMPORTS));
    let mut in_flight = FuturesUnordered::new();
    let mut staged = Vec::with_capacity(regular.len());
    let primary_name = regular[0].rel_path.to_string_lossy().into_owned();
    let file_count = u64::try_from(regular.len()).unwrap_or(u64::MAX);

    for (idx, entry) in regular.into_iter().enumerate() {
        while in_flight.len() >= MAX_CONCURRENT_SMALL_IMPORTS {
            let item = in_flight.next().await.ok_or_else(|| {
                TransportError::Blobs("import queue unexpectedly empty".to_owned())
            })??;
            staged.push(item);
        }

        let store = sender_store.clone();
        let cache = hash_store.clone();
        let sem = Arc::clone(&semaphore);

        in_flight.push(async move {
            let _permit = sem
                .acquire_owned()
                .await
                .map_err(|e| TransportError::Blobs(format!("import semaphore closed: {e}")))?;
            let tt = stage_single_blob(&store, cache.as_deref(), &entry.abs_path).await?;
            let normalized_name = rel_path_to_unix_string(&entry.rel_path);
            Ok::<_, TransportError>((idx, normalized_name, entry.size, tt))
        });
    }

    while let Some(res) = in_flight.next().await {
        staged.push(res?);
    }

    staged.sort_by_key(|(idx, _, _, _)| *idx);

    let mut temp_tags = Vec::with_capacity(staged.len());
    let mut collection = Collection::default();
    let mut total_bytes: u64 = 0;

    for (_, normalized_name, size, tt) in staged {
        collection.push(normalized_name, tt.hash());
        temp_tags.push(tt);
        total_bytes = total_bytes.saturating_add(size);
    }

    let store_ref: &Store = sender_store;
    let col_tag = collection
        .store(store_ref)
        .await
        .map_err(|e| TransportError::Blobs(format!("failed to store collection: {e}")))?;
    sender_store
        .tags()
        .create(col_tag.hash_and_format())
        .await
        .map_err(|e| TransportError::Blobs(format!("failed to pin collection tag: {e}")))?;
    drop(temp_tags);

    let root_hash = *col_tag.hash().as_bytes();
    drop(col_tag);

    Ok(PreparedShare {
        root_hash,
        total_bytes,
        file_count,
        primary_name,
    })
}

async fn stage_single_blob(
    sender_store: &FsStore,
    hash_store: Option<&ArcStore>,
    path: &Path,
) -> Result<iroh_blobs::api::TempTag, TransportError> {
    let abs_path = resolve_abs_path(path)?;
    let before = snapshot_file(&abs_path)?;

    if let Some(store) = hash_store
        && let Ok(Some(cached_bytes)) =
            store.get_cached_hash(&abs_path, before.size, before.mtime_ns, before.inode)
    {
        let cached_hash = Hash::from_bytes(cached_bytes);
        if sender_store.blobs().has(cached_hash).await.unwrap_or(false) {
            let tt = sender_store
                .tags()
                .temp_tag(HashAndFormat::raw(cached_hash))
                .await
                .map_err(|e| {
                    TransportError::Blobs(format!("failed to pin cached blob tag: {e}"))
                })?;
            verify_unchanged(&abs_path, &before)?;
            return Ok(tt);
        }
    }

    let tt = sender_store
        .blobs()
        .add_path_with_opts(AddPathOptions {
            path: abs_path.clone(),
            format: BlobFormat::Raw,
            mode: ImportMode::TryReference,
        })
        .temp_tag()
        .await
        .map_err(|e| TransportError::Blobs(format!("failed to import blob: {e}")))?;

    verify_unchanged(&abs_path, &before)?;

    if let Some(store) = hash_store {
        let entry = HashCacheEntry {
            size: before.size,
            mtime_ns: before.mtime_ns,
            inode: before.inode,
            blake3_hash: *tt.hash().as_bytes(),
        };
        if let Err(err) = store.put_cached_hash(&abs_path, entry) {
            debug!(error = %err, path = %abs_path.display(), "failed to update ArcStore hash cache");
        }
    }

    Ok(tt)
}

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

async fn try_single_preflight(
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

async fn publish_or_refetch_single(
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

async fn try_fetch_collection_fallback(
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

async fn fetch_single_offer_blob(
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

async fn refetch_and_publish_single(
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

async fn export_collection(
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

async fn try_local_dedup_into(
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

async fn try_recover_or_clean_partial(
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

async fn publish_staged_file(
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

fn hash_regular_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 65_536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or(&[]));
    }
    Ok(*hasher.finalize().as_bytes())
}

/// Sanitizes an untrusted relative path against traversal, ANSI escapes, bidi controls,
/// and OS-reserved/illegal filename characters (`C01`, `C02`, `C03`, `H10`, `H11`).
pub(crate) fn sanitize_safe_rel_path(raw: &str) -> Result<PathBuf, TransportError> {
    let normalized = sanitize_rel_path(raw)?;
    let mut safe = PathBuf::new();

    for comp in normalized.components() {
        let Component::Normal(os_seg) = comp else {
            return Err(TransportError::Safety(SafetyError::PathTraversal(
                raw.to_owned(),
            )));
        };
        let seg_str = os_seg.to_string_lossy();
        let display_clean = sanitize_display(&seg_str, MAX_COMPONENT_BYTES);
        let component_clean = sanitize_component(&display_clean);
        safe.push(component_clean);
    }

    if safe.as_os_str().is_empty() {
        return Err(TransportError::Safety(SafetyError::InvalidPath(
            "sanitized relative path is empty".to_owned(),
        )));
    }
    Ok(safe)
}

fn ensure_safe_dir_tree(root: &Path, target: &Path) -> Result<(), TransportError> {
    let rel = target.strip_prefix(root).map_err(|_| {
        TransportError::Safety(SafetyError::PathTraversal(target.display().to_string()))
    })?;
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
                        path: cur,
                    }));
                }
                if !meta.is_dir() {
                    return Err(TransportError::Safety(SafetyError::InvalidPath(format!(
                        "expected directory at {}",
                        cur.display()
                    ))));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&cur)?;
            }
            Err(e) => return Err(TransportError::Io(e)),
        }
    }
    Ok(())
}

fn prepare_export_staging_path(abs_out_dir: &Path, hash: Hash) -> Result<PathBuf, TransportError> {
    let tmp_dir = abs_out_dir.join(".arc-tmp");
    match fs::symlink_metadata(&tmp_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
                    path: tmp_dir,
                }));
            }
            if !meta.is_dir() {
                return Err(TransportError::Safety(SafetyError::InvalidPath(format!(
                    ".arc-tmp is not a directory: {}",
                    tmp_dir.display()
                ))));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(&tmp_dir)?;
        }
        Err(e) => return Err(TransportError::Io(e)),
    }

    let stage_path = tmp_dir.join(format!("{}.export", hash.to_hex()));
    if let Ok(meta) = fs::symlink_metadata(&stage_path) {
        if meta.file_type().is_symlink() {
            return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
                path: stage_path,
            }));
        }
        fs::remove_file(&stage_path)?;
    }
    Ok(stage_path)
}

fn ensure_abs_dir(dir: &Path) -> Result<PathBuf, TransportError> {
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() {
        return Err(TransportError::Safety(SafetyError::SymlinkAtDestination {
            path: dir.to_path_buf(),
        }));
    }
    if !meta.is_dir() {
        return Err(TransportError::InvalidPath {
            path: dir.to_path_buf(),
            reason: "output path is not a directory".to_owned(),
        });
    }
    if meta.permissions().readonly() {
        return Err(TransportError::Safety(SafetyError::DestinationReadOnly {
            path: dir.to_path_buf(),
        }));
    }
    resolve_abs_path(dir)
}

fn resolve_abs_path(path: &Path) -> Result<PathBuf, TransportError> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let cwd = std::env::current_dir()?;
    Ok(cwd.join(path))
}

fn check_writable_space(dir: &Path) -> Result<u64, SafetyError> {
    let meta = fs::symlink_metadata(dir)?;
    if meta.permissions().readonly() {
        return Err(SafetyError::DestinationReadOnly {
            path: dir.to_path_buf(),
        });
    }
    Ok(u64::MAX)
}

fn rel_path_to_unix_string(rel: &Path) -> String {
    let mut parts = Vec::new();
    for comp in rel.components() {
        if let Component::Normal(s) = comp {
            parts.push(s.to_string_lossy().into_owned());
        }
    }
    parts.join("/")
}
