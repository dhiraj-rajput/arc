//! `CPace` pairing between two devices (`G01`-`G03`, `G15`).

mod code;
mod confirm;
mod initiator;
mod pake;
mod responder;

pub use code::PairingCode;
pub use confirm::derive_sas_words;
use confirm::{CONFIRM_DOMAIN_INIT, CONFIRM_DOMAIN_RESP, compute_confirm_mac};
pub use initiator::{InitiatorStart, InitiatorVerification, PairingInitiator};
pub use pake::{CpaceRistrettoProvider, PakeProvider};
pub use responder::{PAIRING_SESSION_TIMEOUT_SECS, PairingResponder, ResponderStepResult};

/// Default lifetime of a one-time pairing code (5 minutes, §4.2).
pub const PAIRING_TTL_SECS: u64 = 300;

/// Maximum failed verification attempts before a pairing code is permanently burned (§4.2, `G01`).
pub const MAX_PAIRING_ATTEMPTS: u8 = 5;

/// Formats a compact pairing URI suitable for terminal display or QR encoding (§4.2).
#[must_use]
pub fn render_pairing_uri(code: &str, endpoint_id_hex: &str, display_name: &str) -> String {
    let clean_name = arc_safety::sanitize_display(display_name, 32).replace(['&', '=', ' '], "_");
    format!("arc-pair://v1?peer={endpoint_id_hex}&code={code}&name={clean_name}")
}
