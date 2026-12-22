#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fmt::Write as _;

use arc_proto::{DEFAULT_CLOCK_SKEW_SECS, ProtoError, TICKET_PREFIX, Ticket};

fn sample_ticket() -> Ticket {
    Ticket {
        endpoint_id: [0x11u8; 32],
        root_hash: [0x22u8; 32],
        file_name: "report.pdf".to_owned(),
        total_bytes: 1_048_576,
        expires_at_unix: 2_000_000_000,
    }
}

#[test]
fn a16_valid_ticket_roundtrips() {
    let ticket = sample_ticket();
    let encoded = ticket.encode().unwrap();
    assert!(encoded.starts_with(TICKET_PREFIX));
    let decoded = Ticket::decode(&encoded, 1_900_000_000).unwrap();
    assert_eq!(decoded, ticket);
}

#[test]
fn a16_wrong_prefix_rejected() {
    let encoded = sample_ticket().encode().unwrap();
    let bad = encoded.replacen("arc1_", "arc2_", 1);
    assert!(matches!(
        Ticket::decode(&bad, 0),
        Err(ProtoError::InvalidPrefix)
    ));
    assert!(matches!(
        Ticket::decode("", 0),
        Err(ProtoError::InvalidPrefix)
    ));
    assert!(matches!(
        Ticket::decode("deadbeef", 0),
        Err(ProtoError::InvalidPrefix)
    ));
}

#[test]
fn a16_bad_checksum_rejected() {
    let mut encoded = sample_ticket().encode().unwrap();
    let last = encoded.pop().unwrap();
    let flipped = if last == '0' { '1' } else { '0' };
    encoded.push(flipped);

    assert!(matches!(
        Ticket::decode(&encoded, 0),
        Err(ProtoError::BadChecksum)
    ));
}

#[test]
fn a16_wrong_length_rejected() {
    let encoded = sample_ticket().encode().unwrap();

    // Odd number of hex chars -> InvalidLength
    let odd = &encoded[..encoded.len() - 1];
    assert!(matches!(
        Ticket::decode(odd, 0),
        Err(ProtoError::InvalidLength)
    ));

    // Shorter than MIN_TICKET_BYTES (86 bytes -> 172 hex chars after prefix) -> InvalidLength
    let below_min = format!("{TICKET_PREFIX}{}", "00".repeat(85));
    assert!(matches!(
        Ticket::decode(&below_min, 0),
        Err(ProtoError::InvalidLength)
    ));

    // Truncated inside valid range fails checksum verification
    let shorter = &encoded[..encoded.len() - 2];
    assert!(matches!(
        Ticket::decode(shorter, 0),
        Err(ProtoError::BadChecksum)
    ));

    // Extended beyond payload fails checksum verification
    let longer = format!("{encoded}00");
    assert!(matches!(
        Ticket::decode(&longer, 0),
        Err(ProtoError::BadChecksum)
    ));

    // Valid CRC32 but mismatched internal name_len -> InvalidLength
    let mut payload = Vec::new();
    payload.extend_from_slice(&[0x11u8; 32]);
    payload.extend_from_slice(&[0x22u8; 32]);
    payload.extend_from_slice(&123u64.to_be_bytes());
    payload.extend_from_slice(&2_000_000_000u64.to_be_bytes());
    payload.extend_from_slice(&10u16.to_be_bytes()); // claims 10 bytes, only 2 follow
    payload.extend_from_slice(b"ab");
    let crc = crc32fast::hash(&payload);
    payload.extend_from_slice(&crc.to_be_bytes());
    let mut mismatched = String::from(TICKET_PREFIX);
    for b in payload {
        let _ = write!(&mut mismatched, "{b:02x}");
    }
    assert!(matches!(
        Ticket::decode(&mismatched, 0),
        Err(ProtoError::InvalidLength)
    ));
}

#[test]
fn a16_expired_ticket_rejected() {
    let encoded = sample_ticket().encode().unwrap();
    assert!(matches!(
        Ticket::decode(&encoded, 2_000_000_000),
        Err(ProtoError::Expired)
    ));
    assert!(matches!(
        Ticket::decode(&encoded, 2_000_000_001),
        Err(ProtoError::Expired)
    ));
}

#[test]
fn a16_invalid_utf8_in_ticket_rejected() {
    // Craft a ticket payload with valid CRC32 but invalid UTF-8 bytes in file_name.
    let mut payload = Vec::new();
    payload.extend_from_slice(&[0x11u8; 32]);
    payload.extend_from_slice(&[0x22u8; 32]);
    payload.extend_from_slice(&123u64.to_be_bytes());
    payload.extend_from_slice(&2_000_000_000u64.to_be_bytes());
    payload.extend_from_slice(&2u16.to_be_bytes());
    payload.extend_from_slice(&[0xFF, 0xFE]);

    let crc = crc32fast::hash(&payload);
    payload.extend_from_slice(&crc.to_be_bytes());

    let mut encoded = String::from(TICKET_PREFIX);
    for b in payload {
        let _ = write!(&mut encoded, "{b:02x}");
    }

    assert!(matches!(
        Ticket::decode(&encoded, 0),
        Err(ProtoError::InvalidUtf8)
    ));
}

#[test]
fn e17_clock_skew_one_hour_tolerance_and_true_expiry() {
    let ticket = sample_ticket();
    let encoded = ticket.encode().unwrap();

    // At +59m59s past expiry, 1-hour skew tolerance still accepts the ticket.
    let within_skew = ticket.expires_at_unix + DEFAULT_CLOCK_SKEW_SECS - 1;
    assert_eq!(
        Ticket::decode_with_skew(&encoded, within_skew, DEFAULT_CLOCK_SKEW_SECS).unwrap(),
        ticket
    );

    // At +1h exact (or beyond), the ticket is treated as genuinely expired.
    let at_skew_limit = ticket.expires_at_unix + DEFAULT_CLOCK_SKEW_SECS;
    assert!(matches!(
        Ticket::decode_with_skew(&encoded, at_skew_limit, DEFAULT_CLOCK_SKEW_SECS),
        Err(ProtoError::Expired)
    ));
}

#[test]
fn invalid_hex_in_ticket_rejected() {
    let encoded = sample_ticket().encode().unwrap();
    // Replace two valid hex characters with non-hex characters of equal length.
    let mut bad_chars: Vec<u8> = encoded.into_bytes();
    let last_idx = bad_chars.len() - 1;
    bad_chars[last_idx] = b'g';
    let invalid = String::from_utf8(bad_chars).unwrap();
    assert!(matches!(
        Ticket::decode(&invalid, 0),
        Err(ProtoError::InvalidHex)
    ));

    let with_space = format!("{TICKET_PREFIX}{}", "zz".repeat(86));
    assert!(matches!(
        Ticket::decode(&with_space, 0),
        Err(ProtoError::InvalidHex)
    ));
}

#[test]
fn uppercase_hex_ticket_accepted() {
    let ticket = sample_ticket();
    let encoded = ticket.encode().unwrap();
    let hex_upper = encoded
        .strip_prefix(TICKET_PREFIX)
        .unwrap()
        .to_ascii_uppercase();
    let upper_ticket = format!("{TICKET_PREFIX}{hex_upper}");
    let decoded = Ticket::decode(&upper_ticket, 1_900_000_000).unwrap();
    assert_eq!(decoded, ticket);
}
