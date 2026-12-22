//! Engine lifecycle event types and [`EventSink`] trait.

use super::{EndpointId, OfferId};

/// Sanitized lifecycle events emitted by [`crate::ArcEngine`] to an [`EventSink`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreEvent {
    /// An incoming offer passed validation and entered the pending queue.
    OfferReceived {
        /// Unique offer identifier.
        offer_id: OfferId,
        /// Remote sender's endpoint ID.
        from: EndpointId,
        /// Number of files in the offer.
        file_count: u64,
        /// Total payload size in bytes.
        total_bytes: u64,
        /// Up to 5 sanitized preview names.
        top_names: Vec<String>,
        /// Optional sanitized note.
        note: Option<String>,
        /// Expiration timestamp in Unix seconds.
        expires_at_unix: u64,
    },
    /// An offer transitioned to a new lifecycle state.
    OfferStateChanged {
        /// Unique offer identifier.
        offer_id: OfferId,
        /// New state label.
        state: &'static str,
        /// Optional sanitized reason/detail.
        reason: Option<String>,
    },
    /// Progress or phase update for an active transfer.
    TransferProgress {
        /// Transfer identifier string.
        transfer_id: String,
        /// Current state label.
        state: &'static str,
        /// Bytes transferred so far.
        bytes_transferred: u64,
        /// Expected total bytes.
        total_bytes: u64,
    },
    /// Transfer verified and published cleanly.
    TransferComplete {
        /// Transfer identifier string.
        transfer_id: String,
        /// Number of files received.
        files_received: u64,
        /// Total bytes received.
        bytes_received: u64,
    },
    /// Transfer failed with a sanitized error message.
    TransferFailed {
        /// Transfer identifier string.
        transfer_id: String,
        /// Failure explanation.
        reason: String,
    },
}

/// Consumer of sanitized [`CoreEvent`] notifications emitted by the engine.
pub trait EventSink: Send + Sync {
    /// Emits a single lifecycle or progress event.
    fn emit(&self, event: CoreEvent);
}
