//! Limits how often resume progress is written.

/// Rate limiter governing how often resume bitfields are flushed to `redb` (§3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistThrottle {
    min_bytes: u64,
    min_interval_secs: u64,
    last_flushed_bytes: u64,
    last_flushed_unix: u64,
}

impl PersistThrottle {
    /// Creates a new throttle flushing after `min_bytes` or `min_interval_secs`.
    #[must_use]
    pub const fn new(min_bytes: u64, min_interval_secs: u64) -> Self {
        Self {
            min_bytes,
            min_interval_secs,
            last_flushed_bytes: 0,
            last_flushed_unix: 0,
        }
    }

    /// Creates a throttle initialized at an existing `(verified_bytes, now_unix)` baseline.
    #[must_use]
    pub const fn with_baseline(
        min_bytes: u64,
        min_interval_secs: u64,
        verified_bytes: u64,
        now_unix: u64,
    ) -> Self {
        Self {
            min_bytes,
            min_interval_secs,
            last_flushed_bytes: verified_bytes,
            last_flushed_unix: now_unix,
        }
    }

    /// Configured minimum verified-byte delta between flushes.
    #[must_use]
    pub const fn min_bytes(&self) -> u64 {
        self.min_bytes
    }

    /// Configured minimum interval in seconds between flushes.
    #[must_use]
    pub const fn min_interval_secs(&self) -> u64 {
        self.min_interval_secs
    }

    /// Total verified bytes at the last recorded flush.
    #[must_use]
    pub const fn last_flushed_bytes(&self) -> u64 {
        self.last_flushed_bytes
    }

    /// Unix timestamp (seconds) of the last recorded flush.
    #[must_use]
    pub const fn last_flushed_unix(&self) -> u64 {
        self.last_flushed_unix
    }

    /// Returns `true` when either the byte delta or elapsed time threshold has been reached.
    #[must_use]
    pub const fn should_flush(&self, verified_bytes: u64, now_unix: u64) -> bool {
        let bytes_delta = verified_bytes.saturating_sub(self.last_flushed_bytes);
        let time_delta = now_unix.saturating_sub(self.last_flushed_unix);
        bytes_delta >= self.min_bytes || time_delta >= self.min_interval_secs
    }

    /// Records that a bitfield flush occurred at `(verified_bytes, now_unix)`.
    pub const fn record_flushed(&mut self, verified_bytes: u64, now_unix: u64) {
        self.last_flushed_bytes = verified_bytes;
        self.last_flushed_unix = now_unix;
    }
}
