#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Cursor;

use arc_proto::{
    MAX_DEVICE_RECORD_BYTES, MAX_MANIFEST_ENTRIES, MAX_NAME_BYTES, MAX_NOTE_BYTES,
    MAX_PAIRING_MSG_BYTES, MAX_TOP_NAMES, OfferReplyKind, OfferSummary, PROTOCOL_VERSION,
    ProtoError, WireMessage, read_frame, write_frame,
};

fn raw_frame(msg: &WireMessage) -> Vec<u8> {
    let payload = postcard::to_allocvec(msg).unwrap();
    let mut out = Vec::from(u32::try_from(payload.len()).unwrap().to_be_bytes());
    out.extend_from_slice(&payload);
    out
}

#[tokio::test]
async fn a08_a14_oversized_strings_rejected_on_encode_and_decode() {
    let oversized_note = "a".repeat(MAX_NOTE_BYTES + 1);
    let offer_bad_note = WireMessage::Offer(OfferSummary {
        offer_id: [1u8; 16],
        root_hash: [2u8; 32],
        file_count: 1,
        total_bytes: 100,
        top_names: vec!["ok.txt".to_owned()],
        note: Some(oversized_note),
        expires_at_unix: 1_800_000_000,
    });

    let mut sink = Vec::new();
    let err = write_frame(&mut sink, &offer_bad_note).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::StringTooLong { field: "note", .. }
    ));

    // Even if a malicious peer sends raw postcard exceeding MAX_NOTE_BYTES, read_frame rejects it.
    let mut cursor = Cursor::new(raw_frame(&offer_bad_note));
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::StringTooLong { field: "note", .. }
    ));

    // Oversized name in Hello
    let bad_hello = WireMessage::Hello {
        version: PROTOCOL_VERSION,
        capabilities: 0,
        device_name: "x".repeat(MAX_NAME_BYTES + 1),
    };
    let mut cursor = Cursor::new(raw_frame(&bad_hello));
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::StringTooLong {
            field: "device_name",
            ..
        }
    ));

    // Oversized top_name
    let bad_top_name = WireMessage::Offer(OfferSummary {
        offer_id: [3u8; 16],
        root_hash: [4u8; 32],
        file_count: 1,
        total_bytes: 1,
        top_names: vec!["n".repeat(MAX_NAME_BYTES + 1)],
        note: None,
        expires_at_unix: 1_800_000_000,
    });
    let mut cursor = Cursor::new(raw_frame(&bad_top_name));
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::StringTooLong {
            field: "top_names",
            ..
        }
    ));

    // Oversized decline reason
    let bad_decline = WireMessage::OfferReply {
        offer_id: [7u8; 16],
        kind: OfferReplyKind::Decline {
            reason: "r".repeat(MAX_NOTE_BYTES + 1),
        },
    };
    let mut cursor = Cursor::new(raw_frame(&bad_decline));
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::StringTooLong {
            field: "reason",
            ..
        }
    ));
}

#[tokio::test]
async fn a08_a14_oversized_collections_and_counts_rejected() {
    // Too many top_names (> MAX_TOP_NAMES)
    let too_many_top = WireMessage::Offer(OfferSummary {
        offer_id: [5u8; 16],
        root_hash: [6u8; 32],
        file_count: 10,
        total_bytes: 100,
        top_names: vec!["a.txt".to_owned(); MAX_TOP_NAMES + 1],
        note: None,
        expires_at_unix: 1_800_000_000,
    });
    let mut cursor = Cursor::new(raw_frame(&too_many_top));
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::TooManyEntries {
            field: "top_names",
            ..
        }
    ));

    // File count exceeding MAX_MANIFEST_ENTRIES
    let huge_count = WireMessage::Offer(OfferSummary {
        offer_id: [8u8; 16],
        root_hash: [9u8; 32],
        file_count: u64::try_from(MAX_MANIFEST_ENTRIES).unwrap() + 1,
        total_bytes: 100,
        top_names: vec![],
        note: None,
        expires_at_unix: 1_800_000_000,
    });
    let mut cursor = Cursor::new(raw_frame(&huge_count));
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::TooManyEntries {
            field: "file_count",
            ..
        }
    ));

    // Oversized pairing CPace share
    let oversized_cpace = WireMessage::PairInit {
        session_id: [1u8; 16],
        cpace_msg: vec![0xAA; MAX_PAIRING_MSG_BYTES + 1],
        device_record: vec![0xBB; 64],
    };
    let mut cursor = Cursor::new(raw_frame(&oversized_cpace));
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::TooManyEntries {
            field: "cpace_msg",
            ..
        }
    ));

    // Oversized serialized DeviceRecord
    let oversized_record = WireMessage::PairResponse {
        session_id: [2u8; 16],
        cpace_msg: vec![0xAA; 32],
        device_record: vec![0xBB; MAX_DEVICE_RECORD_BYTES + 1],
        confirm_mac: [0xCC; 32],
    };
    let mut cursor = Cursor::new(raw_frame(&oversized_record));
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::TooManyEntries {
            field: "device_record",
            ..
        }
    ));

    // Oversized PairReject reason
    let oversized_reject = WireMessage::PairReject {
        session_id: [3u8; 16],
        reason: "r".repeat(MAX_NOTE_BYTES + 1),
    };
    let mut cursor = Cursor::new(raw_frame(&oversized_reject));
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::StringTooLong {
            field: "reason",
            ..
        }
    ));
}
