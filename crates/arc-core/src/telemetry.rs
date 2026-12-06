//! Transfer throughput estimation, clamped monotonic progress, and telemetry snapshots (`D19`, `D20`).

/// Default EWMA smoothing factor (`alpha`) for throughput estimation.
pub const DEFAULT_EWMA_ALPHA: f64 = 0.3;

/// EWMA throughput estimator with monotonic clamped progress (`D19`) and stall/ETA safety (`D20`).
#[derive(Debug, Clone, PartialEq)]
pub struct RateEstimator {
    alpha: f64,
    ewma_bps: f64,
    has_rate_sample: bool,
    last_bytes: u64,
    last_time_ms: Option<u64>,
    max_progress_pct: f64,
}

impl Default for RateEstimator {
    fn default() -> Self {
        Self::new()
    }
}

impl RateEstimator {
    /// Creates a new [`RateEstimator`] with [`DEFAULT_EWMA_ALPHA`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            alpha: DEFAULT_EWMA_ALPHA,
            ewma_bps: 0.0,
            has_rate_sample: false,
            last_bytes: 0,
            last_time_ms: None,
            max_progress_pct: 0.0,
        }
    }

    /// Creates a new [`RateEstimator`] anchored at `start_ms` (milliseconds).
    #[must_use]
    pub const fn with_start_ms(start_ms: u64) -> Self {
        Self {
            alpha: DEFAULT_EWMA_ALPHA,
            ewma_bps: 0.0,
            has_rate_sample: false,
            last_bytes: 0,
            last_time_ms: Some(start_ms),
            max_progress_pct: 0.0,
        }
    }

    /// Creates a new [`RateEstimator`] with a custom EWMA smoothing factor in `(0.0, 1.0]`.
    ///
    /// Invalid values (`NaN`, `<= 0.0`, `> 1.0`) fall back to [`DEFAULT_EWMA_ALPHA`].
    #[must_use]
    pub fn with_alpha(alpha: f64) -> Self {
        let valid_alpha = if alpha.is_finite() && alpha > 0.0 && alpha <= 1.0 {
            alpha
        } else {
            DEFAULT_EWMA_ALPHA
        };
        Self {
            alpha: valid_alpha,
            ewma_bps: 0.0,
            has_rate_sample: false,
            last_bytes: 0,
            last_time_ms: None,
            max_progress_pct: 0.0,
        }
    }

    /// Sets the starting point to `bytes_transferred` without counting it as throughput, for
    /// bytes that were already stored before this observation window (a resumed download).
    pub const fn rebase(&mut self, bytes_transferred: u64, now_ms: u64) {
        self.last_bytes = bytes_transferred;
        self.last_time_ms = Some(now_ms);
    }

    /// Records a progress observation at `now_ms` milliseconds.
    #[allow(clippy::cast_precision_loss)]
    pub fn record(&mut self, bytes_transferred: u64, total_bytes: u64, now_ms: u64) {
        let effective_bytes = bytes_transferred.max(self.last_bytes);

        let raw_pct = if total_bytes == 0 {
            100.0
        } else {
            ((effective_bytes as f64) / (total_bytes as f64)) * 100.0
        };
        let clamped_pct = if raw_pct.is_finite() {
            raw_pct.clamp(0.0, 100.0)
        } else {
            0.0
        };
        self.max_progress_pct = self.max_progress_pct.max(clamped_pct).clamp(0.0, 100.0);

        match self.last_time_ms {
            None => {
                self.last_time_ms = Some(now_ms);
                self.last_bytes = effective_bytes;
            }
            Some(prev_ms) => {
                let dt_ms = now_ms.saturating_sub(prev_ms);
                if dt_ms > 0 {
                    let delta_bytes = effective_bytes.saturating_sub(self.last_bytes);
                    let inst_bps = ((delta_bytes as f64) * 1000.0) / (dt_ms as f64);
                    if inst_bps.is_finite() && inst_bps >= 0.0 {
                        if self.has_rate_sample {
                            self.ewma_bps =
                                self.alpha * inst_bps + (1.0 - self.alpha) * self.ewma_bps;
                        } else {
                            self.ewma_bps = inst_bps;
                            self.has_rate_sample = true;
                        }
                    }
                    if !self.ewma_bps.is_finite() || self.ewma_bps < 0.0 {
                        self.ewma_bps = 0.0;
                    }
                    self.last_time_ms = Some(now_ms);
                    self.last_bytes = effective_bytes;
                }
            }
        }
    }

    /// Returns monotonically non-decreasing progress percentage strictly clamped to `0.0..=100.0` (`D19`).
    #[must_use]
    pub fn progress_pct(&self) -> f64 {
        if self.max_progress_pct.is_finite() {
            self.max_progress_pct.clamp(0.0, 100.0)
        } else {
            0.0
        }
    }

    /// Returns the EWMA throughput in bytes per second (`0` when stalled or unmeasured).
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn throughput_bps(&self) -> u64 {
        if !self.ewma_bps.is_finite() || self.ewma_bps <= 0.0 {
            return 0;
        }
        let rounded = self.ewma_bps.round();
        if !rounded.is_finite() || rounded <= 0.0 {
            0
        } else {
            rounded as u64
        }
    }

    /// Returns `true` when the current estimated throughput is zero (`D20`).
    #[must_use]
    pub fn is_stalled(&self) -> bool {
        self.throughput_bps() == 0
    }

    /// Returns estimated remaining seconds, or `None` when stalled (throughput is `0`) (`D20`).
    #[must_use]
    pub fn eta_secs(&self, bytes_transferred: u64, total_bytes: u64) -> Option<u64> {
        let effective_bytes = bytes_transferred.max(self.last_bytes);
        if effective_bytes >= total_bytes {
            return Some(0);
        }
        let rate = self.throughput_bps();
        if rate == 0 {
            return None;
        }
        let remaining = total_bytes.saturating_sub(effective_bytes);
        Some(remaining.div_ceil(rate))
    }

    /// Builds a [`TransferSnapshot`] from the current estimator state.
    #[must_use]
    pub fn snapshot(
        &self,
        transfer_id: impl Into<String>,
        state: impl Into<String>,
        bytes_transferred: u64,
        total_bytes: u64,
        chunks_verified: u64,
    ) -> TransferSnapshot {
        let effective_bytes = bytes_transferred.max(self.last_bytes);
        let throughput_bps = self.throughput_bps();
        let remaining = total_bytes.saturating_sub(effective_bytes);
        let stalled = remaining > 0 && throughput_bps == 0;
        let eta_secs = if remaining == 0 {
            Some(0)
        } else if throughput_bps == 0 {
            None
        } else {
            Some(remaining.div_ceil(throughput_bps))
        };

        TransferSnapshot {
            transfer_id: transfer_id.into(),
            state: state.into(),
            route: None,
            rtt_ms: None,
            bytes_transferred: effective_bytes,
            total_bytes,
            throughput_bps,
            eta_secs,
            stalled,
            chunks_verified,
        }
    }
}

/// Point-in-time telemetry snapshot for an active, paused, or finished transfer (`D19`, `D20`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferSnapshot {
    /// Hex-encoded transfer identifier.
    pub transfer_id: String,
    /// Current lifecycle state label (e.g., `"transferring"`, `"paused"`, `"verifying"`).
    pub state: String,
    /// Active transport route label (e.g., `"direct"` or `"relay"`), if known.
    pub route: Option<String>,
    /// Measured peer round-trip time in milliseconds, if known.
    pub rtt_ms: Option<u32>,
    /// Verified bytes transferred so far.
    pub bytes_transferred: u64,
    /// Expected total payload bytes.
    pub total_bytes: u64,
    /// Smoothed EWMA throughput in bytes per second.
    pub throughput_bps: u64,
    /// Estimated seconds remaining, or `None` when stalled (`D20`).
    pub eta_secs: Option<u64>,
    /// `true` when remaining bytes > 0 and throughput is `0` (`D20`).
    pub stalled: bool,
    /// Count of verified payload chunks.
    pub chunks_verified: u64,
}

impl TransferSnapshot {
    /// Returns completion percentage clamped to `0.0..=100.0` (`D19`).
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn progress_pct(&self) -> f64 {
        if self.total_bytes == 0 {
            return 100.0;
        }
        let pct = ((self.bytes_transferred as f64) / (self.total_bytes as f64)) * 100.0;
        if pct.is_finite() {
            pct.clamp(0.0, 100.0)
        } else {
            0.0
        }
    }
}
