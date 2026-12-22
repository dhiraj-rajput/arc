//! Small engine formatting and parsing utilities.

use arc_proto::MAX_NOTE_BYTES;
use arc_safety::sanitize_display;

use crate::error::CoreError;
use crate::traits::EndpointId;

/// Parses a 64-character hex string into a 32-byte [`EndpointId`].
pub fn parse_endpoint_id(hex: &str) -> Result<EndpointId, CoreError> {
    crate::state::decode_hex(hex.trim())
        .ok_or_else(|| CoreError::InvalidEndpointId("expected 64 hex chars".to_owned()))
}

/// Sanitizes an untrusted note or reason string to fit within [`MAX_NOTE_BYTES`].
pub(super) fn sanitize_note(raw: &str) -> String {
    let mut s = sanitize_display(raw, MAX_NOTE_BYTES);
    while s.len() > MAX_NOTE_BYTES {
        s.pop();
    }
    s
}
