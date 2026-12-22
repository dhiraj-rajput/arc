//! Offer states and the queue of offers awaiting an answer.

mod dedupe;
mod hex;
mod offer;
mod queue;

pub use hex::{decode_hex, encode_hex};
pub use offer::{OfferDirection, OfferRecord, OfferState};
pub use queue::{InboundInsertOutcome, PendingOfferStore};

/// Maximum number of concurrent pending inbound offers (`L10`).
pub const MAX_PENDING_OFFERS: usize = crate::policy::DEFAULT_MAX_PENDING_OFFERS;

/// Cooldown window (seconds) during which a repeat of a declined `(peer, root_hash)` offer is dropped (§6.4).
pub const DECLINE_COOLDOWN_SECS: u64 = 600;

/// Default offer time-to-live (24 hours in seconds).
pub const DEFAULT_OFFER_TTL_SECS: u64 = 86_400;
