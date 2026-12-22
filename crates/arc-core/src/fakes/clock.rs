//! Deterministic manual clock implementation for tests.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::traits::Clock;

/// Deterministic manual clock backed by an [`AtomicU64`].
#[derive(Debug)]
pub struct FakeClock {
    now_unix: AtomicU64,
}

impl FakeClock {
    /// Creates a fake clock initialized to `initial_unix`.
    #[must_use]
    pub const fn new(initial_unix: u64) -> Self {
        Self {
            now_unix: AtomicU64::new(initial_unix),
        }
    }

    /// Advances the clock forward by `secs`.
    pub fn advance(&self, secs: u64) {
        self.now_unix.fetch_add(secs, Ordering::SeqCst);
    }

    /// Sets the clock to an exact Unix timestamp.
    pub fn set(&self, unix: u64) {
        self.now_unix.store(unix, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now_unix(&self) -> u64 {
        self.now_unix.load(Ordering::SeqCst)
    }
}
