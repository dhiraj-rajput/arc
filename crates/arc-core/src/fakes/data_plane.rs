//! Deterministic in-memory [`DataPlane`] for unit and simulation tests.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use arc_proto::{OfferSummary, Ticket};
use arc_safety::ScannedFile;

use crate::error::CoreError;
use crate::traits::{
    BoxFuture, DataPlane, EndpointId, FetchResult, PreparedShare, ProgressFn, RootHash,
};

#[derive(Debug, Clone)]
struct StoredShare {
    files: Vec<ScannedFile>,
    total_bytes: u64,
}

#[derive(Debug, Default)]
struct FakeDataPlaneState {
    shares: HashMap<RootHash, StoredShare>,
    revoked: Vec<RootHash>,
    corrupt_next_fetch: bool,
    fail_fetch: Option<String>,
}

/// Deterministic in-memory [`DataPlane`] paired with [`super::FakeFs`] or standalone shares.
#[derive(Debug, Clone)]
pub struct FakeDataPlane {
    inner: Arc<Mutex<FakeDataPlaneState>>,
}

impl Default for FakeDataPlane {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeDataPlane {
    /// Creates an empty in-memory data plane.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(FakeDataPlaneState::default())),
        }
    }

    /// Forces the next fetch to return a mismatched root hash (testing integrity verification).
    pub fn set_corrupt_next_fetch(&self, corrupt: bool) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.corrupt_next_fetch = corrupt;
    }

    /// Forces fetch operations to fail with an injected error message.
    pub fn set_fetch_failure(&self, err: Option<String>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.fail_fetch = err;
    }

    /// Pre-registers a synthetic share under `root_hash` (e.g., for cross-instance tests).
    pub fn register_share(&self, root_hash: RootHash, files: Vec<ScannedFile>) {
        let total_bytes = files
            .iter()
            .filter(|f| !f.is_dir)
            .fold(0u64, |acc, f| acc.saturating_add(f.size));
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .shares
            .insert(root_hash, StoredShare { files, total_bytes });
    }

    /// Returns all root hashes revoked via [`DataPlane::revoke_share`].
    #[must_use]
    pub fn revoked_shares(&self) -> Vec<RootHash> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.revoked.clone()
    }
}

impl DataPlane for FakeDataPlane {
    fn send_file(
        &self,
        files: Vec<ScannedFile>,
        _lan_only: bool,
    ) -> BoxFuture<'_, Result<PreparedShare, CoreError>> {
        Box::pin(async move {
            let mut total_bytes = 0u64;
            let mut file_count = 0u64;
            let mut primary_name = String::from("arc-share");
            let mut root_hash = [0u8; 32];

            for (idx, file) in files.iter().enumerate() {
                if !file.is_dir {
                    total_bytes = total_bytes.saturating_add(file.size);
                    file_count = file_count.saturating_add(1);
                    if file_count == 1 {
                        primary_name = file.rel_path.to_string_lossy().into_owned();
                    }
                }
                // Deterministic pseudo-hash over relative paths & sizes for fake tests.
                for (b_idx, b) in file
                    .rel_path
                    .to_string_lossy()
                    .as_bytes()
                    .iter()
                    .enumerate()
                {
                    let slot = idx.wrapping_add(b_idx) & 31;
                    root_hash[slot] ^= *b;
                }
                for (b_idx, b) in file.size.to_be_bytes().iter().enumerate() {
                    let slot = idx.wrapping_add(b_idx) & 31;
                    root_hash[slot] = root_hash[slot].wrapping_add(*b);
                }
            }

            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .shares
                .insert(root_hash, StoredShare { files, total_bytes });

            Ok(PreparedShare {
                root_hash,
                total_bytes,
                file_count,
                primary_name,
            })
        })
    }

    fn fetch_by_ticket<'a>(
        &'a self,
        ticket: Ticket,
        out_dir: PathBuf,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<FetchResult, CoreError>> {
        Box::pin(async move {
            progress(ticket.total_bytes >> 1);
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(msg) = &guard.fail_fetch {
                return Err(CoreError::DataPlane(msg.clone()));
            }
            let share = guard
                .shares
                .get(&ticket.root_hash)
                .cloned()
                .ok_or_else(|| CoreError::DataPlane("ticket share not found".to_owned()))?;
            let files_received =
                u64::try_from(share.files.iter().filter(|f| !f.is_dir).count()).unwrap_or(u64::MAX);
            let mut root_hash = ticket.root_hash;
            if guard.corrupt_next_fetch {
                guard.corrupt_next_fetch = false;
                root_hash[0] ^= 0xFF;
            }
            Ok(FetchResult {
                root_hash,
                out_dir,
                files_received,
                bytes_received: share.total_bytes,
                files: Vec::new(),
            })
        })
    }

    fn fetch_offer<'a>(
        &'a self,
        _peer: EndpointId,
        summary: OfferSummary,
        selection: Option<Vec<usize>>,
        out_dir: PathBuf,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<FetchResult, CoreError>> {
        Box::pin(async move {
            progress(summary.total_bytes >> 1);
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(msg) = &guard.fail_fetch {
                return Err(CoreError::DataPlane(msg.clone()));
            }
            let share = guard
                .shares
                .get(&summary.root_hash)
                .cloned()
                .ok_or_else(|| CoreError::DataPlane("offer share not found".to_owned()))?;

            let (files_received, bytes_received) = match selection {
                Some(indices) => {
                    let mut count = 0u64;
                    let mut bytes = 0u64;
                    for idx in indices {
                        if let Some(file) = share.files.get(idx)
                            && !file.is_dir
                        {
                            count = count.saturating_add(1);
                            bytes = bytes.saturating_add(file.size);
                        }
                    }
                    (count, bytes)
                }
                None => (
                    u64::try_from(share.files.iter().filter(|f| !f.is_dir).count())
                        .unwrap_or(u64::MAX),
                    share.total_bytes,
                ),
            };

            let mut root_hash = summary.root_hash;
            if guard.corrupt_next_fetch {
                guard.corrupt_next_fetch = false;
                root_hash[0] ^= 0xFF;
            }

            Ok(FetchResult {
                root_hash,
                out_dir,
                files_received,
                bytes_received,
                files: Vec::new(),
            })
        })
    }

    fn revoke_share(&self, root_hash: [u8; 32]) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.shares.remove(&root_hash);
            guard.revoked.push(root_hash);
            Ok(())
        })
    }
}
