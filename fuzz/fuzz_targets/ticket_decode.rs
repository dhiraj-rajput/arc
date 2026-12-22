#![no_main]

use arc_proto::{DEFAULT_CLOCK_SKEW_SECS, Ticket};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(input) = std::str::from_utf8(data) {
        if let Ok(ticket) = Ticket::decode_with_skew(input, 0, DEFAULT_CLOCK_SKEW_SECS) {
            if let Ok(reencoded) = ticket.encode() {
                let decoded = Ticket::decode_with_skew(&reencoded, 0, DEFAULT_CLOCK_SKEW_SECS);
                assert_eq!(decoded.ok(), Some(ticket));
            }
        }
        let _ = Ticket::decode(input, u64::MAX);
    }
});
