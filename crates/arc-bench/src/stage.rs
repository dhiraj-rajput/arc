//! Sender-side blob and collection staging into `iroh-blobs` `FsStore`.

use std::path::Path;

use anyhow::{Context, Result, anyhow};
use arc_safety::sanitize_rel_path;
use iroh_blobs::{
    BlobFormat, Hash,
    api::{Store, blobs::AddPathOptions, proto::ImportMode},
    format::collection::Collection,
    store::fs::FsStore,
};
use tokio::task::JoinSet;

use super::WorkloadFileSpec;

pub(super) const BOUNDED_CONCURRENCY: usize = 32;

pub(super) async fn stage_large(
    sender_store: &FsStore,
    src_dir: &Path,
    spec: &WorkloadFileSpec,
) -> Result<Hash> {
    let safe_rel = sanitize_rel_path(&spec.rel_path)
        .map_err(|err| anyhow!("invalid rel path '{}': {err}", spec.rel_path))?;
    let abs_path = src_dir.join(safe_rel);
    let tag_info = sender_store
        .blobs()
        .add_path_with_opts(AddPathOptions {
            path: abs_path,
            format: BlobFormat::Raw,
            mode: ImportMode::TryReference,
        })
        .with_tag()
        .await
        .map_err(|err| anyhow!("sender add_path_with_opts: {err:?}"))?;
    Ok(tag_info.hash)
}

pub(super) async fn stage_collection(
    sender_store: &FsStore,
    src_dir: &Path,
    specs: &[WorkloadFileSpec],
) -> Result<Hash> {
    let mut join_set = JoinSet::new();
    let mut imported = Vec::with_capacity(specs.len());

    for (idx, spec) in specs.iter().enumerate() {
        while join_set.len() >= BOUNDED_CONCURRENCY {
            let item = join_set
                .join_next()
                .await
                .ok_or_else(|| anyhow!("import JoinSet unexpectedly empty"))?
                .context("import task join")??;
            imported.push(item);
        }

        let safe_rel = sanitize_rel_path(&spec.rel_path)
            .map_err(|err| anyhow!("invalid rel path '{}': {err}", spec.rel_path))?;
        let abs_path = src_dir.join(safe_rel);
        let rel_name = spec.rel_path.clone();
        let store = sender_store.clone();

        join_set.spawn(async move {
            let temp_tag = store
                .blobs()
                .add_path_with_opts(AddPathOptions {
                    path: abs_path,
                    format: BlobFormat::Raw,
                    mode: ImportMode::TryReference,
                })
                .temp_tag()
                .await
                .map_err(|err| anyhow!("sender import '{rel_name}': {err:?}"))?;
            Ok::<_, anyhow::Error>((idx, rel_name, temp_tag))
        });
    }

    while let Some(res) = join_set.join_next().await {
        imported.push(res.context("import task join")??);
    }

    imported.sort_by_key(|(idx, _, _)| *idx);

    let mut collection = Collection::default();
    let mut temp_tags = Vec::with_capacity(imported.len());
    for (_, rel_name, tt) in imported {
        collection.push(rel_name, tt.hash());
        temp_tags.push(tt);
    }

    let store_ref: &Store = sender_store;
    let col_tag = collection
        .store(store_ref)
        .await
        .map_err(|err| anyhow!("store collection: {err:?}"))?;
    sender_store
        .tags()
        .create(col_tag.hash_and_format())
        .await
        .map_err(|err| anyhow!("pin collection tag: {err:?}"))?;

    let root_hash = col_tag.hash();
    drop(col_tag);
    drop(temp_tags);
    Ok(root_hash)
}
