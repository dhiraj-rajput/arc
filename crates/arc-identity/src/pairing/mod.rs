//! `CPace` pairing between two devices (`G01`-`G03`, `G15`).

mod code;
mod confirm;
mod initiator;
mod pake;
mod responder;

use std::fmt::Write as _;

pub use code::PairingCode;
pub use confirm::derive_sas_words;
use confirm::{CONFIRM_DOMAIN_INIT, CONFIRM_DOMAIN_RESP, compute_confirm_mac};
pub use initiator::{InitiatorStart, InitiatorVerification, PairingInitiator};
pub use pake::CpaceRistrettoProvider;
pub use responder::{PAIRING_SESSION_TIMEOUT_SECS, PairingResponder, ResponderStepResult};

/// Default lifetime of a one-time pairing code (5 minutes, §4.2).
pub const PAIRING_TTL_SECS: u64 = 300;

/// Maximum failed verification attempts before a pairing code is permanently burned (§4.2, `G01`).
pub const MAX_PAIRING_ATTEMPTS: u8 = 5;

/// Percent-encodes URI query values per RFC 3986 unreserved characters (`A-Za-z0-9-._~`).
fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(*byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Formats a compact pairing URI suitable for terminal display or QR encoding (§4.2).
#[must_use]
pub fn render_pairing_uri(code: &str, endpoint_id_hex: &str, display_name: &str) -> String {
    let clean_name = arc_safety::sanitize_display(display_name, 32);
    let enc_peer = percent_encode_query(endpoint_id_hex);
    let enc_code = percent_encode_query(code);
    let enc_name = percent_encode_query(&clean_name);
    format!("arc-pair://v1?peer={enc_peer}&code={enc_code}&name={enc_name}")
}
