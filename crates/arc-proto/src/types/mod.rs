//! Wire protocol constants and message definitions for Arc (`arc/1`).

mod constants;
mod messages;
mod validate;

pub use constants::{
    ALPN, CAP_IDENTITY, CAP_MULTI_FILE, CAP_PAIRING, CAP_RESUME, CAP_SELECTIVE, KNOWN_CAPABILITIES,
    MAX_DEVICE_RECORD_BYTES, MAX_FRAME_BYTES, MAX_MANIFEST_ENTRIES, MAX_NAME_BYTES, MAX_NOTE_BYTES,
    MAX_PAIRING_MSG_BYTES, MAX_TOP_NAMES, PROTOCOL_VERSION,
};
pub use messages::{OfferReplyKind, OfferSummary, WireMessage};
pub use validate::{check_alpn, check_protocol_version};
