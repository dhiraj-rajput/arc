#![forbid(unsafe_code)]
//! Wire protocol framing and ticket encoding for Arc.

pub mod codec;
pub mod error;
pub mod ticket;
pub mod types;

pub use codec::{read_frame, read_frame_with_timeout, write_frame};
pub use error::ProtoError;
pub use ticket::{DEFAULT_CLOCK_SKEW_SECS, TICKET_PREFIX, Ticket};
pub use types::{
    ALPN, CAP_IDENTITY, CAP_MULTI_FILE, CAP_PAIRING, CAP_RESUME, CAP_SELECTIVE,
    KNOWN_CAPABILITIES, MAX_DEVICE_RECORD_BYTES, MAX_FRAME_BYTES, MAX_MANIFEST_ENTRIES,
    MAX_NAME_BYTES, MAX_NOTE_BYTES, MAX_PAIRING_MSG_BYTES, MAX_TOP_NAMES, OfferReplyKind,
    OfferSummary, PROTOCOL_VERSION, WireMessage, check_alpn, check_protocol_version,
};
