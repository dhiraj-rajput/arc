//! Bounded Rayon hashing pool with pre/post drift verification (`B11`, `F13`).

use std::path::Path;

use crate::drift::{FileFingerprint, snapshot_file, verify_unchanged};
use crate::error::SafetyError;

/// Dedicated Rayon thread pool sized to `(available_parallelism - 1).max(1)` for BLAKE3 hashing.
#[derive(Debug)]
pub struct HashPool {
    pool: rayon::ThreadPool,
    threads: usize,
}

impl HashPool {
    /// Creates a [`HashPool`] sized to `(available_parallelism - 1).max(1)` worker threads.
    pub fn new() -> Result<Self, SafetyError> {
        let cpus = std::thread::available_parallelism().map_or(2, std::num::NonZeroUsize::get);
        let threads = cpus.saturating_sub(1).max(1);
        Self::with_threads(threads)
    }

    /// Creates a [`HashPool`] with an explicit worker thread count (clamped to `>= 1`).
    pub fn with_threads(threads: usize) -> Result<Self, SafetyError> {
        let clamped = threads.max(1);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(clamped)
            .thread_name(|idx| format!("arc-hash-{idx}"))
            .build()
            .map_err(|err| SafetyError::WorkerFailure(err.to_string()))?;
        Ok(Self {
            pool,
            threads: clamped,
        })
    }

    /// Returns the number of worker threads in this pool.
    #[must_use]
    pub const fn num_threads(&self) -> usize {
        self.threads
    }

    /// Hashes `path` with `blake3::Hasher::update_mmap_rayon` inside the pool and verifies
    /// the file's fingerprint did not change during hashing (`B11`).
    pub fn hash_file_checked(
        &self,
        path: &Path,
    ) -> Result<([u8; 32], FileFingerprint), SafetyError> {
        let before = snapshot_file(path)?;
        let hash = self.pool.install(|| -> Result<[u8; 32], SafetyError> {
            let mut hasher = blake3::Hasher::new();
            hasher.update_mmap_rayon(path)?;
            Ok(*hasher.finalize().as_bytes())
        })?;
        verify_unchanged(path, &before)?;
        Ok((hash, before))
    }
}
