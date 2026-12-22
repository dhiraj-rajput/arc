#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Cursor;

use arc_proto::{
    ALPN, CAP_RESUME, CAP_SELECTIVE, MAX_FRAME_BYTES, PROTOCOL_VERSION, ProtoError, WireMessage,
    check_alpn, check_protocol_version, read_frame, write_frame,
};

#[tokio::test]
async fn a01_empty_one_byte_and_truncated_frames_rejected() {
    // 0 bytes on stream -> TruncatedFrame
    let mut empty_stream = Cursor::new(Vec::<u8>::new());
    let err = read_frame(&mut empty_stream).await.unwrap_err();
    assert!(matches!(err, ProtoError::TruncatedFrame));

    // 1 byte on stream (incomplete length prefix) -> TruncatedFrame
    let mut one_byte = Cursor::new(vec![0x01u8]);
    let err = read_frame(&mut one_byte).await.unwrap_err();
    assert!(matches!(err, ProtoError::TruncatedFrame));

    // Length prefix == 0 -> EmptyFrame
    let mut zero_len = Cursor::new(0u32.to_be_bytes().to_vec());
    let err = read_frame(&mut zero_len).await.unwrap_err();
    assert!(matches!(err, ProtoError::EmptyFrame));

    // Declared length 10, body only 3 bytes -> TruncatedFrame
    let mut truncated_body = Vec::from(10u32.to_be_bytes());
    truncated_body.extend_from_slice(&[1, 2, 3]);
    let mut cursor = Cursor::new(truncated_body);
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(err, ProtoError::TruncatedFrame));
}

#[tokio::test]
async fn a02_oversized_length_prefix_rejected_pre_alloc() {
    // 4 GiB (u32::MAX) declared length with no body at all:
    // if read_frame allocated before checking bounds, this would OOM/panic.
    let mut four_gib = Cursor::new(u32::MAX.to_be_bytes().to_vec());
    let err = read_frame(&mut four_gib).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::FrameTooLarge {
            len,
            max
        } if len == usize::try_from(u32::MAX).unwrap() && max == MAX_FRAME_BYTES
    ));

    // Just over MAX_FRAME_BYTES
    let over_cap = u32::try_from(MAX_FRAME_BYTES + 1).unwrap();
    let mut over_cursor = Cursor::new(over_cap.to_be_bytes().to_vec());
    let err = read_frame(&mut over_cursor).await.unwrap_err();
    assert!(matches!(
        err,
        ProtoError::FrameTooLarge { len, max } if len == MAX_FRAME_BYTES + 1 && max == MAX_FRAME_BYTES
    ));
}

#[tokio::test]
async fn a03_valid_length_garbage_body_rejected() {
    let garbage = [0xFFu8; 32];
    let mut framed = Vec::from(u32::try_from(garbage.len()).unwrap().to_be_bytes());
    framed.extend_from_slice(&garbage);

    let mut cursor = Cursor::new(framed);
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(err, ProtoError::Decode(_)));
}

#[tokio::test]
async fn a04_unknown_tag_rejected_and_unknown_capability_ignored() {
    // Postcard encodes enum variant index as leading varint; variant 99 does not exist.
    let unknown_tag_payload = [99u8, 1, 2, 3];
    let mut framed = Vec::from(
        u32::try_from(unknown_tag_payload.len())
            .unwrap()
            .to_be_bytes(),
    );
    framed.extend_from_slice(&unknown_tag_payload);

    let mut cursor = Cursor::new(framed);
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(err, ProtoError::Decode(_)));

    // Unknown high capability bits are accepted and masked by known_capabilities().
    let unknown_cap_bit = 1u64 << 60;
    let hello = WireMessage::Hello {
        version: PROTOCOL_VERSION,
        capabilities: CAP_SELECTIVE | CAP_RESUME | unknown_cap_bit,
        device_name: "peer".to_owned(),
    };

    let mut wire = Vec::new();
    write_frame(&mut wire, &hello).await.unwrap();

    let mut reader = Cursor::new(wire);
    let decoded = read_frame(&mut reader).await.unwrap();
    assert_eq!(decoded, hello);
    assert_eq!(
        decoded.known_capabilities(),
        Some(CAP_SELECTIVE | CAP_RESUME)
    );
}

#[test]
fn a05_alpn_and_protocol_version_helpers() {
    assert!(check_alpn(ALPN).is_ok());
    assert!(matches!(
        check_alpn(b"arc/2"),
        Err(ProtoError::IncompatibleAlpn)
    ));
    assert!(matches!(check_alpn(b""), Err(ProtoError::IncompatibleAlpn)));

    assert!(check_protocol_version(PROTOCOL_VERSION).is_ok());
    assert!(matches!(
        check_protocol_version(PROTOCOL_VERSION + 1),
        Err(ProtoError::IncompatibleVersion {
            got: 2,
            expected: 1
        })
    ));
}

#[tokio::test]
async fn trailing_garbage_after_valid_frame_rejected() {
    let msg = WireMessage::Cancel {
        offer_id: [0x42u8; 16],
    };
    let mut payload = postcard::to_allocvec(&msg).unwrap();
    payload.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);

    let mut framed = Vec::from(u32::try_from(payload.len()).unwrap().to_be_bytes());
    framed.extend_from_slice(&payload);

    let mut cursor = Cursor::new(framed);
    let err = read_frame(&mut cursor).await.unwrap_err();
    assert!(matches!(err, ProtoError::Decode(_)));
}
