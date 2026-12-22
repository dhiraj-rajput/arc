//! Sender-side blob staging and tag revocation.

use std::path::Path;
use std::sync::Arc;

use arc_core::PreparedShare;
use arc_safety::{SafetyError, ScannedFile, snapshot_file, verify_unchanged};
use arc_storage::{ArcStore, HashCacheEntry};
use iroh_blobs::{
    BlobFormat, Hash, HashAndFormat,
    api::{Store, blobs::AddPathOptions, proto::ImportMode},
    format::collection::Collection,
    store::fs::FsStore,
};
use n0_future::{FuturesUnordered, StreamExt};
use tokio::sync::Semaphore;
use tracing::debug;

use super::paths::{rel_path_to_unix_string, resolve_abs_path};
use crate::error::TransportError;

/// Maximum concurrent file imports when staging multi-file selections (`arc-bench` / ADR 0005).
pub const MAX_CONCURRENT_SMALL_IMPORTS: usize = 32;

/// Stages scanned sender files in `sender_store` with drift verification (`B11`–`B13`),
/// optional `ArcStore` hash caching, and bounded concurrency (`MAX_CONCURRENT_SMALL_IMPORTS = 32`).
pub(crate) async fn send_file_blobs(
    sender_store: &FsStore,
    hash_store: Option<Arc<ArcStore>>,
    files: Vec<ScannedFile>,
) -> Result<PreparedShare, TransportError> {
    let (empty_dirs, regular): (Vec<ScannedFile>, Vec<ScannedFile>) =
        files.into_iter().partition(|f| f.is_dir);
    if regular.is_empty() {
        return Err(TransportError::Safety(SafetyError::EmptySelection));
    }

    // Only use raw single-blob format when there are NO empty directories to preserve.
    if regular.len() == 1 && empty_dirs.is_empty() {
        let single = &regular[0];
        let tt = stage_single_blob(sender_store, hash_store.as_deref(), &single.abs_path).await?;
        sender_store
            .tags()
            .create(tt.hash_and_format())
            .await
            .map_err(|e| TransportError::Blobs(format!("failed to pin blob tag: {e}")))?;

        let hash = *tt.hash().as_bytes();
        let primary_name = rel_path_to_unix_string(&single.rel_path);
        debug!(hash = %tt.hash(), size = single.size, "staged single blob");
        drop(tt);
        return Ok(PreparedShare {
            root_hash: hash,
            total_bytes: single.size,
            file_count: 1,
            primary_name,
        });
    }

    // Multi-file (or single-file + empty-dirs) transfer: import with bounded concurrency
    // (`MAX_CONCURRENT_SMALL_IMPORTS = 32`) and bundle into a persistent `Collection`.
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_SMALL_IMPORTS));
    let mut in_flight = FuturesUnordered::new();
    let mut staged = Vec::with_capacity(regular.len());
    let primary_name = rel_path_to_unix_string(&regular[0].rel_path);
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
    let dir_marker = if empty_dirs.is_empty() {
        None
    } else {
        let tag = sender_store
            .blobs()
            .add_slice(b"")
            .temp_tag()
            .await
            .map_err(|e| TransportError::Blobs(format!("failed to import marker: {e}")))?;
        Some(tag)
    };

    let mut temp_tags = Vec::with_capacity(staged.len());
    let mut collection = Collection::default();
    let mut total_bytes: u64 = 0;

    for (_, normalized_name, size, tt) in staged {
        collection.push(normalized_name, tt.hash());
        temp_tags.push(tt);
        total_bytes = total_bytes.saturating_add(size);
    }

    if let Some(marker) = &dir_marker {
        for dir in &empty_dirs {
            let name = format!("{}/", rel_path_to_unix_string(&dir.rel_path));
            collection.push(name, marker.hash());
        }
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
    drop(dir_marker);

    let root_hash = *col_tag.hash().as_bytes();
    drop(col_tag);

    Ok(PreparedShare {
        root_hash,
        total_bytes,
        file_count,
        primary_name,
    })
}

/// Deletes all persistent tags in `store` pointing at `root_hash` so `iroh-blobs` GC can reclaim
/// disk space when a share is cancelled or a receive completes.
pub(crate) async fn delete_tags_for_hash(
    store: &FsStore,
    root_hash: [u8; 32],
) -> Result<(), TransportError> {
    let target = Hash::from_bytes(root_hash);
    let stream = store
        .tags()
        .list()
        .await
        .map_err(|e| TransportError::Blobs(format!("failed to list blob tags: {e}")))?;
    tokio::pin!(stream);
    let mut matching_names = Vec::new();
    while let Some(item) = stream.next().await {
        let info =
            item.map_err(|e| TransportError::Blobs(format!("failed to read blob tag entry: {e}")))?;
        if info.hash == target {
            matching_names.push(info.name);
        }
    }
    for name in matching_names {
        store
            .tags()
            .delete(name)
            .await
            .map_err(|e| TransportError::Blobs(format!("failed to delete blob tag: {e}")))?;
    }
    Ok(())
}

pub(super) async fn stage_single_blob(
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
