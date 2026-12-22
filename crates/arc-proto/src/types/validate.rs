//! Wire message bounds validation and handshake helpers.

use crate::error::ProtoError;

use super::constants::{
    ALPN, MAX_DEVICE_RECORD_BYTES, MAX_MANIFEST_ENTRIES, MAX_NAME_BYTES, MAX_NOTE_BYTES,
    MAX_PAIRING_MSG_BYTES, MAX_TOP_NAMES, PROTOCOL_VERSION,
};
use super::messages::{OfferReplyKind, OfferSummary, WireMessage};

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
