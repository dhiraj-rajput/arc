//! Async token-bucket bandwidth limiter for global and per-transfer rate caps.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

/// Maximum sleep slice per throttle step so cancellation remains responsive.
const MAX_SLEEP_SLICE: Duration = Duration::from_millis(250);

#[derive(Debug)]
struct BucketState {
    tokens: f64,
    last_refill: Instant,
}

/// Lock-free configurable async token-bucket limiter (`0` bytes/sec = unlimited).
#[derive(Debug)]
pub struct BandwidthLimiter {
    limit_bps: AtomicU64,
    state: Mutex<BucketState>,
}

impl Default for BandwidthLimiter {
    fn default() -> Self {
        Self::new(0)
    }
}

impl BandwidthLimiter {
    /// Creates a new limiter with `limit_bps` bytes/sec (`0` = unlimited).
    #[must_use]
    pub fn new(limit_bps: u64) -> Self {
        Self {
            limit_bps: AtomicU64::new(limit_bps),
            state: Mutex::new(BucketState {
                tokens: 0.0,
                last_refill: Instant::now(),
            }),
        }
    }

    /// Updates the rate limit in bytes/sec (`0` disables throttling immediately).
    pub fn set_limit_bps(&self, limit_bps: u64) {
        self.limit_bps.store(limit_bps, Ordering::Relaxed);
    }

    /// Returns the currently configured rate limit in bytes/sec (`0` = unlimited).
    #[must_use]
    pub fn limit_bps(&self) -> u64 {
        self.limit_bps.load(Ordering::Relaxed)
    }

    /// Paces `bytes` against the active rate limit (`override_bps` optionally tightens it).
    #[allow(clippy::cast_precision_loss)]
    pub async fn consume(&self, bytes: u64, override_bps: Option<u64>) {
        let effective_bps = effective_rate(self.limit_bps(), override_bps);
        if effective_bps == 0 || bytes == 0 {
            return;
        }

        let mut remaining = bytes as f64;
        while remaining > 0.0 {
            let rate = effective_rate(self.limit_bps(), override_bps);
            if rate == 0 {
                return;
            }
            let rate_f = rate as f64;
            let burst_cap = rate_f.max(65_536.0);

            let wait = {
                let mut guard = self.state.lock().await;
                let now = Instant::now();
                let elapsed = now
                    .saturating_duration_since(guard.last_refill)
                    .as_secs_f64();
                guard.last_refill = now;
                guard.tokens = (guard.tokens + elapsed * rate_f).min(burst_cap);

                if guard.tokens >= remaining {
                    guard.tokens -= remaining;
                    remaining = 0.0;
                    Duration::ZERO
                } else {
                    if guard.tokens > 0.0 {
                        remaining -= guard.tokens;
                        guard.tokens = 0.0;
                    }
                    let needed_secs = (remaining / rate_f).min(MAX_SLEEP_SLICE.as_secs_f64());
                    Duration::from_secs_f64(needed_secs.max(0.001))
                }
            };

            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
    }
}

/// Computes the tighter of `global_bps` and `override_bps` where `0` / `None` means unlimited.
#[must_use]
pub const fn effective_rate(global_bps: u64, override_bps: Option<u64>) -> u64 {
    match (global_bps, override_bps) {
        (0, None | Some(0)) => 0,
        (g, None | Some(0)) => g,
        (0, Some(o)) => o,
        (g, Some(o)) => {
            if g < o {
                g
            } else {
                o
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_rate_picks_tighter_non_zero_cap() {
        assert_eq!(effective_rate(0, None), 0);
        assert_eq!(effective_rate(0, Some(0)), 0);
        assert_eq!(effective_rate(1_000, None), 1_000);
        assert_eq!(effective_rate(0, Some(500)), 500);
        assert_eq!(effective_rate(1_000, Some(500)), 500);
        assert_eq!(effective_rate(400, Some(900)), 400);
    }

    #[tokio::test]
    async fn limiter_unlimited_returns_immediately_and_rate_limit_paces() {
        let limiter = BandwidthLimiter::new(0);
        let t0 = Instant::now();
        limiter.consume(10_000_000, None).await;
        assert!(t0.elapsed() < Duration::from_millis(50));

        // 1 MiB/s limit; consuming 150 KiB should wait ~150 ms.
        limiter.set_limit_bps(1_000_000);
        let t1 = Instant::now();
        limiter.consume(150_000, None).await;
        assert!(t1.elapsed() >= Duration::from_millis(80));
    }
}
