//! Wire protocol constants and message definitions for Arc (`arc/1`).

use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

/// ALPN identifier for the Arc v1 control/transfer protocol.
pub const ALPN: &[u8] = b"arc/1";

/// Protocol version number carried in [`WireMessage::Hello`].
pub const PROTOCOL_VERSION: u16 = 1;

/// Maximum serialized wire frame size in bytes (1 MiB).
pub const MAX_FRAME_BYTES: usize = 1_048_576;

/// Maximum byte length of a file name, top name, or device name.
pub const MAX_NAME_BYTES: usize = 512;

/// Maximum byte length of an offer note or decline reason.
pub const MAX_NOTE_BYTES: usize = 256;

/// Maximum number of manifest entries permitted in a single offer or selection.
pub const MAX_MANIFEST_ENTRIES: usize = 1_000_000;

/// Maximum number of preview names carried in [`OfferSummary::top_names`].
pub const MAX_TOP_NAMES: usize = 5;

/// Maximum serialized `CPace` wire share byte length in pairing frames.
pub const MAX_PAIRING_MSG_BYTES: usize = 256;

/// Maximum serialized `DeviceRecord` payload size in pairing frames.
pub const MAX_DEVICE_RECORD_BYTES: usize = 2048;

/// Capability bit: receiver supports selective file acceptance.
pub const CAP_SELECTIVE: u64 = 1 << 0;

/// Capability bit: peer supports resumable verified streaming.
pub const CAP_RESUME: u64 = 1 << 1;

/// Capability bit: peer supports multi-file folder transfers.
pub const CAP_MULTI_FILE: u64 = 1 << 2;

/// Capability bit: peer supports long-term Ed25519 identities and signed device records.
pub const CAP_IDENTITY: u64 = 1 << 3;

/// Capability bit: peer supports `CPace` balanced-PAKE pairing frames.
pub const CAP_PAIRING: u64 = 1 << 4;

/// Mask of capability bits recognized by this version of `arc-proto`.
pub const KNOWN_CAPABILITIES: u64 =
    CAP_SELECTIVE | CAP_RESUME | CAP_MULTI_FILE | CAP_IDENTITY | CAP_PAIRING;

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
        /// Decision (`Accept`, `Decline`, or `Defer`).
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
        /// Serialized signed [`arc_identity::DeviceRecord`] payload.
        device_record: Vec<u8>,
    },
    /// Responder `CPace` share, signed device record, and key confirmation MAC.
    PairResponse {
        /// Pairing session identifier matching `PairInit`.
        session_id: [u8; 16],
        /// `CPace` responder public share bytes.
        cpace_msg: Vec<u8>,
        /// Serialized signed device record payload.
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
        /// Optional list of selected file indices within the manifest.
        selection: Option<Vec<usize>>,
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
    /// Validates all string and collection caps on this message.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::Hello { device_name, .. } => {
                check_str_cap("device_name", device_name, MAX_NAME_BYTES)?;
            }
            Self::Offer(summary) => summary.validate()?,
            Self::OfferReply { kind, .. } => kind.validate()?,
            Self::PairInit {
                cpace_msg,
                device_record,
                ..
            }
            | Self::PairResponse {
                cpace_msg,
                device_record,
                ..
            } => {
                check_bytes_cap("cpace_msg", cpace_msg.len(), MAX_PAIRING_MSG_BYTES)?;
                check_bytes_cap(
                    "device_record",
                    device_record.len(),
                    MAX_DEVICE_RECORD_BYTES,
                )?;
            }
            Self::PairReject { reason, .. } => {
                check_str_cap("reason", reason, MAX_NOTE_BYTES)?;
            }
            Self::Cancel { .. } | Self::PairConfirm { .. } => {}
        }
        Ok(())
    }

    /// Returns only the known capability bits for [`WireMessage::Hello`], ignoring unknown bits.
    #[must_use]
    pub const fn known_capabilities(&self) -> Option<u64> {
        match self {
            Self::Hello { capabilities, .. } => Some(*capabilities & KNOWN_CAPABILITIES),
            _ => None,
        }
    }
}

impl OfferSummary {
    /// Validates all caps on this offer summary.
    pub fn validate(&self) -> Result<(), ProtoError> {
        let max_entries_u64 = u64::try_from(MAX_MANIFEST_ENTRIES).unwrap_or(u64::MAX);
        if self.file_count > max_entries_u64 {
            return Err(ProtoError::TooManyEntries {
                field: "file_count",
                len: self.file_count,
                max: max_entries_u64,
            });
        }
        if self.top_names.len() > MAX_TOP_NAMES {
            return Err(ProtoError::TooManyEntries {
                field: "top_names",
                len: u64::try_from(self.top_names.len()).unwrap_or(u64::MAX),
                max: u64::try_from(MAX_TOP_NAMES).unwrap_or(u64::MAX),
            });
        }
        for name in &self.top_names {
            check_str_cap("top_names", name, MAX_NAME_BYTES)?;
        }
        if let Some(note) = &self.note {
            check_str_cap("note", note, MAX_NOTE_BYTES)?;
        }
        Ok(())
    }
}

impl OfferReplyKind {
    /// Validates all caps on this offer reply.
    pub fn validate(&self) -> Result<(), ProtoError> {
        match self {
            Self::Accept {
                selection: Some(sel),
            } => {
                if sel.len() > MAX_MANIFEST_ENTRIES {
                    return Err(ProtoError::TooManyEntries {
                        field: "selection",
                        len: u64::try_from(sel.len()).unwrap_or(u64::MAX),
                        max: u64::try_from(MAX_MANIFEST_ENTRIES).unwrap_or(u64::MAX),
                    });
                }
            }
            Self::Decline { reason } | Self::Failed { reason } => {
                check_str_cap("reason", reason, MAX_NOTE_BYTES)?;
            }
            Self::Accept { selection: None } | Self::Defer | Self::Completed => {}
        }
        Ok(())
    }
}

/// Checks that the negotiated ALPN matches [`ALPN`].
pub fn check_alpn(alpn: &[u8]) -> Result<(), ProtoError> {
    if alpn == ALPN {
        Ok(())
    } else {
        Err(ProtoError::IncompatibleAlpn)
    }
}

/// Checks that the peer's protocol version matches [`PROTOCOL_VERSION`].
pub fn check_protocol_version(version: u16) -> Result<(), ProtoError> {
    if version == PROTOCOL_VERSION {
        Ok(())
    } else {
        Err(ProtoError::IncompatibleVersion {
            got: version,
            expected: PROTOCOL_VERSION,
        })
    }
}

fn check_str_cap(field: &'static str, value: &str, max: usize) -> Result<(), ProtoError> {
    if value.len() > max {
        Err(ProtoError::StringTooLong {
            field,
            len: value.len(),
            max,
        })
    } else {
        Ok(())
    }
}

fn check_bytes_cap(field: &'static str, len: usize, max: usize) -> Result<(), ProtoError> {
    if len > max {
        Err(ProtoError::TooManyEntries {
            field,
            len: u64::try_from(len).unwrap_or(u64::MAX),
            max: u64::try_from(max).unwrap_or(u64::MAX),
        })
    } else {
        Ok(())
    }
}
