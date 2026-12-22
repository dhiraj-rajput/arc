//! Control-plane wire message data structures.

use serde::{Deserialize, Serialize};

use super::constants::KNOWN_CAPABILITIES;

/// Top-level control-plane wire message exchanged over an Arc QUIC stream.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum WireMessage {
    /// Initial handshake exchanging protocol version, capability bitmask, and device name.
    Hello {
        /// Wire protocol version (`PROTOCOL_VERSION`).
        version: u16,
        /// Bitmask of advertised capabilities; unknown bits are ignored by receivers.
        capabilities: u64,
        /// Sender's display device name (capped at `MAX_NAME_BYTES`).
        device_name: String,
    },
    /// Transfer offer sent from sender to receiver.
    Offer(OfferSummary),
    /// Receiver's response to a pending offer.
    OfferReply {
        /// Identifier of the offer being answered.
        offer_id: [u8; 16],
        /// Decision (`Accept`, `Decline`, `Defer`, `Completed`, or `Failed`).
        kind: OfferReplyKind,
    },
    /// Sender cancellation of a previously sent offer.
    Cancel {
        /// Identifier of the offer being cancelled.
        offer_id: [u8; 16],
    },
    /// Initial `CPace` pairing message carrying initiator share and signed device record.
    PairInit {
        /// Unique pairing session identifier.
        session_id: [u8; 16],
        /// `CPace` initiator public share bytes.
        cpace_msg: Vec<u8>,
        /// Serialized signed `DeviceRecord` payload.
        device_record: Vec<u8>,
    },
    /// Responder `CPace` share, signed device record, and key confirmation MAC.
    PairResponse {
        /// Pairing session identifier matching `PairInit`.
        session_id: [u8; 16],
        /// `CPace` responder public share bytes.
        cpace_msg: Vec<u8>,
        /// Serialized signed `DeviceRecord` payload.
        device_record: Vec<u8>,
        /// BLAKE3 responder key confirmation MAC.
        confirm_mac: [u8; 32],
    },
    /// Final initiator confirmation with optional SAS acceptance.
    PairConfirm {
        /// Pairing session identifier.
        session_id: [u8; 16],
        /// BLAKE3 initiator key confirmation MAC.
        confirm_mac: [u8; 32],
        /// Whether initiator confirmed the optional 4-word SAS.
        sas_accepted: bool,
    },
    /// Pairing rejection sent on invalid code, expiry, concurrency conflict, or SAS mismatch.
    PairReject {
        /// Pairing session identifier.
        session_id: [u8; 16],
        /// Sanitized rejection reason.
        reason: String,
    },
}

/// Summary metadata describing a transfer offer.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct OfferSummary {
    /// Unique random 128-bit offer identifier.
    pub offer_id: [u8; 16],
    /// BLAKE3 root hash of the transfer manifest.
    pub root_hash: [u8; 32],
    /// Total number of files in the offer.
    pub file_count: u64,
    /// Total byte size across all offered files.
    pub total_bytes: u64,
    /// Up to `MAX_TOP_NAMES` preview file names (each capped at `MAX_NAME_BYTES`).
    pub top_names: Vec<String>,
    /// Optional human note from the sender (capped at `MAX_NOTE_BYTES`).
    pub note: Option<String>,
    /// Offer expiration timestamp in Unix seconds.
    pub expires_at_unix: u64,
}

/// Receiver decision for an incoming offer.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum OfferReplyKind {
    /// Accept all files (`selection: None`) or a subset of manifest indices.
    Accept {
        /// Optional list of selected file indices within the manifest (architecture-independent `u32`).
        selection: Option<Vec<u32>>,
    },
    /// Decline the offer with an optional human-readable reason (capped at `MAX_NOTE_BYTES`).
    Decline {
        /// Explanation shown to the sender.
        reason: String,
    },
    /// Defer decision for later.
    Defer,
    /// The accepted payload was downloaded and verified.
    Completed,
    /// The accepted payload could not be downloaded or verified.
    Failed {
        /// Explanation shown to the sender.
        reason: String,
    },
}

impl WireMessage {
    /// Returns only the known capability bits for [`WireMessage::Hello`], ignoring unknown bits.
    #[must_use]
    pub const fn known_capabilities(&self) -> Option<u64> {
        match self {
            Self::Hello { capabilities, .. } => Some(*capabilities & KNOWN_CAPABILITIES),
            _ => None,
        }
    }
}
