//! Receiver-side export from `iroh-blobs` `FsStore` and BLAKE3 payload verification.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail};
use arc_safety::sanitize_rel_path;
use iroh_blobs::{
    Hash,
    api::{Store, blobs::ExportOptions, proto::ExportMode},
    format::collection::Collection,
    store::fs::FsStore,
};
use tokio::task::JoinSet;

use super::{KIB, WorkloadFileSpec, stage::BOUNDED_CONCURRENCY};

const MMAP_THRESHOLD_BYTES: u64 = 64 * KIB;

struct ExportedEntry {
    path: PathBuf,
    hash_bytes: [u8; 32],
    expected_size: u64,
    exported_bytes: u64,
}

pub(super) async fn verify_blake3_files(expected: Vec<(PathBuf, [u8; 32], u64)>) -> Result<()> {
    tokio::task::spawn_blocking(move || -> Result<()> {
        for (path, expected_hash, expected_size) in expected {
            let meta = fs::metadata(&path)
                .with_context(|| format!("stat exported file {}", path.display()))?;
            if meta.len() != expected_size {
                bail!(
                    "size mismatch for {}: expected {}, got {}",
                    path.display(),
                    expected_size,
                    meta.len()
                );
            }
            let actual_hash = if meta.len() >= MMAP_THRESHOLD_BYTES {
                let mut hasher = blake3::Hasher::new();
                hasher
                    .update_mmap_rayon(&path)
                    .with_context(|| format!("blake3 mmap {}", path.display()))?;
                hasher.finalize()
            } else {
                let bytes = fs::read(&path)
                    .with_context(|| format!("read exported file {}", path.display()))?;
                blake3::hash(&bytes)
            };
            if actual_hash != expected_hash {
                bail!("BLAKE3 verification mismatch for {}", path.display());
            }
        }
        Ok(())
    })
    .await
    .context("verify task join")?
}

pub(super) async fn export_large(
    recv_store: &FsStore,
    root_hash: Hash,
    dst_dir: &Path,
    spec: &WorkloadFileSpec,
) -> Result<Vec<(PathBuf, [u8; 32], u64)>> {
    let safe_rel = sanitize_rel_path(&spec.rel_path)
        .map_err(|err| anyhow!("invalid rel path '{}': {err}", spec.rel_path))?;
    let dst_path = dst_dir.join(safe_rel);
    if let Some(parent) = dst_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create export parent {}", parent.display()))?;
    }

    let exported_bytes = recv_store
        .blobs()
        .export_with_opts(ExportOptions {
            hash: root_hash,
            mode: ExportMode::Copy,
            target: dst_path.clone(),
        })
        .finish()
        .await
        .map_err(|err| anyhow!("receiver export: {err:?}"))?;

    if exported_bytes != spec.size_bytes {
        bail!(
            "exported byte count mismatch: expected {}, got {}",
            spec.size_bytes,
            exported_bytes
        );
    }

    Ok(vec![(dst_path, *root_hash.as_bytes(), spec.size_bytes)])
}

pub(super) async fn export_collection(
    recv_store: &FsStore,
    root_hash: Hash,
    dst_dir: &Path,
    specs: &[WorkloadFileSpec],
    expected_total_bytes: u64,
) -> Result<Vec<(PathBuf, [u8; 32], u64)>> {
    let store_ref: &Store = recv_store;
    let collection = Collection::load(root_hash, store_ref)
        .await
        .map_err(|err| anyhow!("load collection: {err:?}"))?;

    let entries: Vec<(String, Hash)> = collection.into_iter().collect();
    if entries.len() != specs.len() {
        bail!(
            "collection entry count mismatch: expected {}, got {}",
            specs.len(),
            entries.len()
        );
    }

    let mut targets = Vec::with_capacity(entries.len());
    let mut parent_dirs = BTreeSet::new();
    for ((raw_name, blob_hash), spec) in entries.into_iter().zip(specs.iter()) {
        if raw_name != spec.rel_path {
            bail!(
                "collection entry name mismatch: expected '{}', got '{}'",
                spec.rel_path,
                raw_name
            );
        }
        let safe_rel = sanitize_rel_path(&raw_name)
            .map_err(|err| anyhow!("invalid exported rel path '{raw_name}': {err}"))?;
        let dst_path = dst_dir.join(safe_rel);
        if let Some(parent) = dst_path.parent() {
            parent_dirs.insert(parent.to_path_buf());
        }
        targets.push((dst_path, blob_hash, spec.size_bytes));
    }

    for dir in parent_dirs {
        fs::create_dir_all(&dir).with_context(|| format!("create export dir {}", dir.display()))?;
    }

    let mut join_set: JoinSet<Result<ExportedEntry>> = JoinSet::new();
    let mut total_exported: u64 = 0;
    let mut verify_targets = Vec::with_capacity(targets.len());

    let mut record_entry = |res: Result<ExportedEntry>| -> Result<()> {
        let entry = res?;
        if entry.exported_bytes != entry.expected_size {
            bail!(
                "exported byte count mismatch for {}: expected {}, got {}",
                entry.path.display(),
                entry.expected_size,
                entry.exported_bytes
            );
        }
        total_exported = total_exported.saturating_add(entry.exported_bytes);
        verify_targets.push((entry.path, entry.hash_bytes, entry.expected_size));
        Ok(())
    };

    for (dst_path, blob_hash, expected_size) in targets {
        while join_set.len() >= BOUNDED_CONCURRENCY {
            let joined = join_set
                .join_next()
                .await
                .ok_or_else(|| anyhow!("export JoinSet unexpectedly empty"))?
                .context("export task join")?;
            record_entry(joined)?;
        }

        let store = recv_store.clone();
        join_set.spawn(async move {
            let exported_bytes = store
                .blobs()
                .export_with_opts(ExportOptions {
                    hash: blob_hash,
                    mode: ExportMode::Copy,
                    target: dst_path.clone(),
                })
                .finish()
                .await
                .map_err(|err| anyhow!("export {}: {err:?}", dst_path.display()))?;
            Ok(ExportedEntry {
                path: dst_path,
                hash_bytes: *blob_hash.as_bytes(),
                expected_size,
                exported_bytes,
            })
        });
    }

    while let Some(res) = join_set.join_next().await {
        record_entry(res.context("export task join")?)?;
    }

    if total_exported != expected_total_bytes {
        bail!(
            "total exported bytes mismatch: expected {expected_total_bytes}, got {total_exported}"
        );
    }

    Ok(verify_targets)
}
