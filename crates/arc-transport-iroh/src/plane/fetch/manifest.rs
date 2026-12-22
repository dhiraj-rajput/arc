//! Pre-download browsable folder manifest fetch (`HashSeq` + metadata blob only, 0 payload bytes).

use arc_core::EndpointId;
use arc_proto::MAX_MANIFEST_ENTRIES;
use arc_safety::sanitize_display;
use iroh_blobs::{Hash, HashAndFormat};

use super::{FetchContext, MAX_HASH_SEQ_BYTES, extract_collection_meta_hash, load_collection};
use crate::error::TransportError;
use crate::plane::download::{BASE_SLACK_BYTES, download_cap, download_capped};

/// Maximum display width for individual manifest paths returned to UI callers.
const MAX_MANIFEST_NAME_WIDTH: usize = 256;

/// Downloads only the collection `HashSeq` and metadata blob from `from` (zero payload bytes)
/// and returns sanitized relative paths up to [`MAX_MANIFEST_ENTRIES`].
///
/// Returns an empty `Vec` when `root_hash` is a single raw file rather than a collection.
pub(crate) async fn fetch_collection_manifest_blobs(
    ctx: &FetchContext<'_>,
    from: EndpointId,
    root_hash: [u8; 32],
) -> Result<Vec<String>, TransportError> {
    let peer_id = iroh::EndpointId::from_bytes(&from)
        .map_err(|e| TransportError::Endpoint(format!("invalid peer endpoint id: {e}")))?;
    let hash = Hash::from_bytes(root_hash);

    // 1. Fetch only the raw `HashSeq` blob (bounded by `MAX_HASH_SEQ_BYTES`).
    let seq_cap = MAX_HASH_SEQ_BYTES.saturating_add(BASE_SLACK_BYTES);
    download_capped(ctx, HashAndFormat::raw(hash), peer_id, seq_cap).await?;

    let Some((meta_hash, entry_count)) = extract_collection_meta_hash(ctx, hash).await? else {
        return Ok(Vec::new());
    };

    // 2. Fetch only the collection metadata blob (file names, zero payload bytes).
    let meta_cap = download_cap(0, entry_count.saturating_add(1));
    download_capped(ctx, HashAndFormat::raw(meta_hash), peer_id, meta_cap).await?;

    let collection = load_collection(ctx, hash).await?;
    let mut names = Vec::with_capacity(collection.len().min(MAX_MANIFEST_ENTRIES));
    for (raw_name, _) in collection.iter().take(MAX_MANIFEST_ENTRIES) {
        if raw_name.ends_with('/') {
            continue;
        }
        names.push(sanitize_display(raw_name, MAX_MANIFEST_NAME_WIDTH));
    }
    Ok(names)
}
