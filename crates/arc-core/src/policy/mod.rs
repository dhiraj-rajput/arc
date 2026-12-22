//! 6-step offer policy engine (§6.4, ADR 0008): blocking, unknown rate limits (`H08`),
//! auto-accept caps/disk space (`H12`–`H13`), global bounds, and quiet hours (`H16`).

mod eval;

use std::collections::{HashMap, VecDeque};

use arc_proto::OfferSummary;

use crate::traits::EndpointId;

pub use eval::evaluate_offer_policy;

/// Default maximum total pending inbound offers (§6.4, `L10`).
pub const DEFAULT_MAX_PENDING_OFFERS: usize = 20;

/// Default maximum pending inbound offers per sender endpoint (§6.4).
pub const DEFAULT_MAX_PENDING_PER_PEER: usize = 5;

/// Default maximum offer size (1 TiB, §6.4).
pub const DEFAULT_MAX_OFFER_BYTES: u64 = 1024 * 1024 * 1024 * 1024;

/// Default unknown-sender offer rate limit per hour (`H08`, §6.4).
pub const DEFAULT_UNKNOWN_PER_HOUR: usize = 3;

/// Sliding window duration (1 hour) for unknown-sender offer rate limiting.
const RATE_WINDOW_SECS: u64 = 3_600;

/// Per-contact auto-accept constraints (§4.3, §6.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoAcceptRule {
    /// Maximum accepted offer bytes (`0` = unlimited). Over cap falls back to prompt (`H12`).
    pub max_bytes: u64,
    /// Optional lowercase file extensions allowed without extension dot (`"png"`, `"txt"`).
    pub allowed_extensions: Vec<String>,
    /// Optional destination folder override.
    pub dest_dir: Option<String>,
}

/// Trust context passed by the daemon/caller into policy evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PeerTrustSnapshot {
    /// Whether the sender belongs to a paired, non-revoked contact.
    pub is_known: bool,
    /// Whether the contact or identity/device is blocked or revoked (`G10`, `F05`).
    pub is_blocked_or_revoked: bool,
    /// Whether the contact is fully trusted (skips OS quarantine `C19`).
    pub fully_trusted: bool,
    /// Optional active auto-accept rule for this contact.
    pub auto_accept: Option<AutoAcceptRule>,
}

/// Daily UTC hour window `[start_hour, end_hour)` during which notifications are suppressed (`H16`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHours {
    /// Inclusive UTC hour `0..24` when quiet hours start.
    pub start_hour: u8,
    /// Exclusive UTC hour `0..24` when quiet hours end (wraps past midnight when `< start_hour`).
    pub end_hour: u8,
}

impl QuietHours {
    /// Returns `true` when `hour_utc` falls inside this quiet-hours window.
    #[must_use]
    pub const fn contains(self, hour_utc: u8) -> bool {
        let h = match hour_utc.checked_rem(24) {
            Some(v) => v,
            None => 0,
        };
        let s = match self.start_hour.checked_rem(24) {
            Some(v) => v,
            None => 0,
        };
        let e = match self.end_hour.checked_rem(24) {
            Some(v) => v,
            None => 0,
        };
        if s == e {
            return false;
        }
        if s < e {
            h >= s && h < e
        } else {
            h >= s || h < e
        }
    }
}

/// Policy configuration thresholds for incoming offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyConfig {
    /// Global pending offer queue cap (default 20).
    pub max_pending: usize,
    /// Per-peer pending offer cap (default 5).
    pub max_per_peer: usize,
    /// Maximum offer payload size in bytes (default 1 TiB).
    pub max_offer_bytes: u64,
    /// Maximum inbound offers per hour from an unknown sender (default 3).
    pub unknown_per_hour: usize,
    /// Optional quiet-hours schedule (`H16`).
    pub quiet_hours: Option<QuietHours>,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            max_pending: DEFAULT_MAX_PENDING_OFFERS,
            max_per_peer: DEFAULT_MAX_PENDING_PER_PEER,
            max_offer_bytes: DEFAULT_MAX_OFFER_BYTES,
            unknown_per_hour: DEFAULT_UNKNOWN_PER_HOUR,
            quiet_hours: None,
        }
    }
}

/// Decision produced by [`evaluate_offer_policy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    /// Identity blocked or revoked: drop silently with no notification (`G10`, `F05`).
    DropSilent,
    /// Unknown sender exceeded rate limit (`H08`): reject.
    RejectRateLimited,
    /// Offer exceeded global pending/per-peer/size cap: reject with reason.
    RejectOverCap {
        /// Explanation returned to sender / logged locally.
        reason: String,
    },
    /// Auto-accept matched cleanly and destination disk has headroom (`H13`): start transfer immediately.
    AutoAccept {
        /// Optional contact-specific destination subfolder/override.
        dest_dir: Option<String>,
        /// Whether to skip OS quarantine (`C19`).
        fully_trusted: bool,
    },
    /// Auto-accept matched rule but destination volume lacks headroom (`H13`): refuse & notify user.
    AutoAcceptInsufficientSpace {
        /// Bytes required including 5% headroom.
        required: u64,
        /// Bytes currently free on destination volume.
        available: u64,
    },
    /// Queue in inbox without desktop chime during quiet hours (`H16`).
    QueueSilent,
    /// Queue in pending inbox and notify user on all enabled channels.
    PendingNotify,
}

/// Sliding 1-hour rate limiter for unknown senders (`H08`).
#[derive(Debug, Default)]
pub struct UnknownRateLimiter {
    windows: HashMap<EndpointId, VecDeque<u64>>,
}

impl UnknownRateLimiter {
    /// Records an offer from unknown `peer` at `now_unix` and returns `true` if allowed under `max_per_hour`.
    ///
    /// Evicts expired timestamps across all tracked peers so memory remains bounded over time.
    pub fn check_and_record(
        &mut self,
        peer: EndpointId,
        now_unix: u64,
        max_per_hour: usize,
    ) -> bool {
        self.prune_expired(now_unix);
        if max_per_hour == 0 {
            return false;
        }
        let queue = self.windows.entry(peer).or_default();
        if queue.len() >= max_per_hour {
            return false;
        }
        queue.push_back(now_unix);
        true
    }

    /// Removes expired timestamps and drops peers with no remaining active entries.
    pub fn prune_expired(&mut self, now_unix: u64) {
        self.windows.retain(|_, queue| {
            while let Some(&front) = queue.front() {
                if now_unix.saturating_sub(front) >= RATE_WINDOW_SECS {
                    let _ = queue.pop_front();
                } else {
                    break;
                }
            }
            !queue.is_empty()
        });
    }

    /// Number of distinct peers currently holding at least one active rate-limit sample.
    #[must_use]
    pub fn tracked_peers(&self) -> usize {
        self.windows.len()
    }
}

/// Inputs required for deterministic 6-step offer policy evaluation (§6.4).
#[derive(Debug)]
pub struct PolicyEvalInput<'a> {
    /// Sender peer endpoint identifier.
    pub peer: EndpointId,
    /// Validated wire offer summary.
    pub summary: &'a OfferSummary,
    /// Trust state for sender.
    pub trust: &'a PeerTrustSnapshot,
    /// Total currently pending inbound offers.
    pub pending_total: usize,
    /// Currently pending inbound offers from this sender.
    pub pending_from_peer: usize,
    /// Available free bytes on target volume.
    pub available_dest_bytes: u64,
    /// Current hour in UTC (`0..24`) for quiet hours check (`H16`).
    pub hour_utc: u8,
    /// Policy thresholds.
    pub config: &'a PolicyConfig,
    /// Current timestamp (Unix seconds).
    pub now_unix: u64,
}
