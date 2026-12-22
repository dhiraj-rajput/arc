#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use std::path::PathBuf;

use arc_core::fakes::{FakeClock, FakeDataPlane, FakeFs, FakeTransport, RecordingEventSink};
use arc_core::{
    ArcEngine, Clock, CoreError, CoreEvent, DEFAULT_OFFER_TTL_SECS, Fs, OfferAction, OfferState,
    RealFs, SendOutcomeState, SystemClock, parse_endpoint_id,
};
use arc_proto::{OfferReplyKind, OfferSummary, WireMessage};

fn make_engine(
    id_byte: u8,
) -> ArcEngine<FakeTransport, FakeDataPlane, FakeClock, FakeFs, RecordingEventSink> {
    ArcEngine::new(
        FakeTransport::new([id_byte; 32]),
        FakeDataPlane::new(),
        FakeClock::new(10_000),
        FakeFs::new(10_000_000),
        RecordingEventSink::new(),
    )
}

#[tokio::test]
async fn ticket_send_and_get_flow_with_fakes() {
    let sender = make_engine(0xAA);
    sender
        .fs()
        .insert_file("/tmp/report.pdf", vec![0x42u8; 2048]);

    let send_res = sender
        .send(&[PathBuf::from("/tmp/report.pdf")], None, None, false)
        .await
        .unwrap();
    assert_eq!(send_res.state, SendOutcomeState::Queued);
    let ticket = send_res.ticket.expect("ticket mode returns ticket");
    assert!(ticket.starts_with("arc1_"));

    // Receiver shares the in-memory data plane in this simulation.
    let receiver = ArcEngine::new(
        FakeTransport::new([0xBB; 32]),
        sender.data_plane().clone(),
        FakeClock::new(10_050),
        FakeFs::new(10_000_000),
        RecordingEventSink::new(),
    );

    let out_dir = PathBuf::from("/downloads");
    let got = receiver.get_by_ticket(&ticket, &out_dir).await.unwrap();
    assert_eq!(got.files_received, 1);
    assert_eq!(got.bytes_received, 2048);
    assert_eq!(got.out_dir, out_dir);

    assert!(receiver.events().events().iter().any(|ev| {
        matches!(
            ev,
            CoreEvent::TransferComplete {
                files_received: 1,
                bytes_received: 2048,
                ..
            }
        )
    }));

    // Within the 1-hour peer clock-skew window (E17), the ticket is still accepted.
    receiver.clock().advance(DEFAULT_OFFER_TTL_SECS);
    let skew_ok = receiver.get_by_ticket(&ticket, &out_dir).await.unwrap();
    assert_eq!(skew_ok.bytes_received, 2048);

    // Advancing past TTL + DEFAULT_CLOCK_SKEW_SECS rejects the ticket deterministically.
    receiver.clock().advance(arc_proto::DEFAULT_CLOCK_SKEW_SECS);
    let expired_err = receiver.get_by_ticket(&ticket, &out_dir).await.unwrap_err();
    assert!(matches!(
        expired_err,
        CoreError::Proto(arc_proto::ProtoError::Expired)
    ));
}

#[tokio::test]
async fn ticket_integrity_and_disk_space_checks() {
    let engine = make_engine(0x11);
    engine.fs().insert_file("/src/data.bin", vec![7u8; 4096]);
    let send_res = engine
        .send(&[PathBuf::from("/src/data.bin")], None, None, false)
        .await
        .unwrap();
    let ticket = send_res.ticket.unwrap();

    // Insufficient space check refuses download before calling DataPlane.
    engine.fs().set_available_space(100);
    let err = engine
        .get_by_ticket(&ticket, &PathBuf::from("/dest"))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        CoreError::InsufficientSpace {
            required: 4096,
            available: 100
        }
    ));

    // Restore space, inject corrupted hash from DataPlane.
    engine.fs().set_available_space(100_000);
    engine.data_plane().set_corrupt_next_fetch(true);
    let err = engine
        .get_by_ticket(&ticket, &PathBuf::from("/dest"))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::IntegrityMismatch { .. }));
}

#[tokio::test]
async fn peer_offer_accept_and_sanitization() {
    let sender = make_engine(0x21);
    let receiver = ArcEngine::new(
        FakeTransport::new([0x22; 32]),
        sender.data_plane().clone(),
        FakeClock::new(20_000),
        FakeFs::new(10_000_000),
        RecordingEventSink::new(),
    );

    sender.fs().insert_file("/share/photo.png", vec![1u8; 512]);
    let send_res = sender
        .send(
            &[PathBuf::from("/share/photo.png")],
            Some(receiver.endpoint_id()),
            Some("hello\x1b[31m!\x07"),
            true,
        )
        .await
        .unwrap();
    assert!(send_res.ticket.is_none());
    assert_eq!(send_res.state, SendOutcomeState::Queued);

    let sent_wires = sender.transport().sent_wires();
    assert_eq!(sent_wires.len(), 1);
    assert!(sent_wires[0].lan_only);

    let WireMessage::Offer(summary) = sent_wires[0].message.clone() else {
        panic!("expected Offer wire message");
    };
    let offer_id = summary.offer_id;

    // Deliver offer to receiver.
    let action = receiver
        .receive_offer(sender.endpoint_id(), summary)
        .unwrap();
    assert_eq!(action, OfferAction::Pending(offer_id));

    // Verify note in emitted event has ANSI escapes stripped.
    let has_clean_note = receiver.events().events().iter().any(|ev| {
        matches!(
            ev,
            CoreEvent::OfferReceived { note: Some(n), .. } if !n.contains('\x1b') && !n.contains('\x07')
        )
    });
    assert!(has_clean_note);

    // Receiver accepts the offer.
    let got = receiver
        .accept_offer(offer_id, None, &PathBuf::from("/recv"))
        .await
        .unwrap();
    assert_eq!(got.files_received, 1);
    assert_eq!(got.bytes_received, 512);
    assert_eq!(receiver.offer_state(&offer_id), Some(OfferState::Complete));
    assert_eq!(receiver.transport().accepted_offers().len(), 1);

    // Sender handles OfferReply::Accept on its outbound state.
    sender
        .handle_wire_message(
            receiver.endpoint_id(),
            WireMessage::OfferReply {
                offer_id,
                kind: OfferReplyKind::Accept { selection: None },
            },
        )
        .unwrap();
    assert!(matches!(
        sender.offer_state(&offer_id),
        Some(OfferState::Accepted { selection: None })
    ));
}

#[tokio::test]
async fn peer_offer_decline_cancel_and_bidi_sanitization() {
    let sender = make_engine(0x21);
    let receiver = ArcEngine::new(
        FakeTransport::new([0x22; 32]),
        sender.data_plane().clone(),
        FakeClock::new(20_000),
        FakeFs::new(10_000_000),
        RecordingEventSink::new(),
    );

    // Decline flow on an offer with bidi/ANSI filename.
    let malicious_summary = OfferSummary {
        offer_id: [0x55; 16],
        root_hash: [0x66; 32],
        file_count: 1,
        total_bytes: 64,
        top_names: vec!["gpj.\u{202e}exe".to_owned()],
        note: None,
        expires_at_unix: 30_000,
    };
    assert_eq!(
        receiver
            .receive_offer(sender.endpoint_id(), malicious_summary)
            .unwrap(),
        OfferAction::Pending([0x55; 16])
    );
    assert!(receiver.events().events().iter().any(|ev| {
        matches!(
            ev,
            CoreEvent::OfferReceived { top_names, .. }
                if top_names.first().is_some_and(|s| s.contains("[U+202E]"))
        )
    }));

    receiver
        .decline_offer([0x55; 16], "no\x1b[2Jthanks")
        .await
        .unwrap();
    assert!(matches!(
        receiver.offer_state(&[0x55; 16]),
        Some(OfferState::Declined { .. })
    ));

    // Cancellation flow on a third offer.
    let cancel_summary = OfferSummary {
        offer_id: [0x77; 16],
        root_hash: [0x88; 32],
        file_count: 1,
        total_bytes: 64,
        top_names: vec!["doc.txt".to_owned()],
        note: None,
        expires_at_unix: 30_000,
    };
    receiver
        .receive_offer(sender.endpoint_id(), cancel_summary)
        .unwrap();
    receiver.cancel_offer([0x77; 16]).await.unwrap();
    assert_eq!(
        receiver.offer_state(&[0x77; 16]),
        Some(OfferState::Cancelled)
    );
}

fn parse_hex_offer_id(hex: &str) -> [u8; 16] {
    let mut oid = [0u8; 16];
    for (idx, chunk) in hex.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        oid[idx] = u8::from_str_radix(std::str::from_utf8(chunk).unwrap(), 16).unwrap();
    }
    oid
}

#[tokio::test]
async fn engine_doctor_sweep_wire_errors_and_real_fs_clock() {
    let engine = make_engine(0x31);

    // Empty paths and empty directory selection errors
    assert!(matches!(
        engine.send(&[], None, None, false).await.unwrap_err(),
        CoreError::EmptyPaths
    ));
    engine
        .fs()
        .create_dir_all(&PathBuf::from("/empty_dir"))
        .unwrap();
    assert!(matches!(
        engine
            .send(&[PathBuf::from("/empty_dir")], None, None, false)
            .await
            .unwrap_err(),
        CoreError::Safety(arc_safety::SafetyError::PathNotFound { .. })
    ));

    // Doctor probe and pending_offers + sweep_expired
    let checks = engine.doctor().await.unwrap();
    assert_ne!(checks, Vec::new());

    let offer = OfferSummary {
        offer_id: [0x99; 16],
        root_hash: [0xAA; 32],
        file_count: 1,
        total_bytes: 12,
        top_names: vec!["a.txt".to_owned()],
        note: None,
        expires_at_unix: 10_050,
    };
    engine
        .handle_wire_message([0x32; 32], WireMessage::Offer(offer))
        .unwrap();
    assert_eq!(engine.pending_offers().len(), 1);
    engine.clock().advance(100);
    let expired = engine.sweep_expired();
    assert_eq!(expired, vec![[0x99; 16]]);

    // Hello + Cancel + OfferReply::Decline/Defer + transport send failure
    engine
        .handle_wire_message(
            [0x32; 32],
            WireMessage::Hello {
                version: 1,
                capabilities: 1,
                device_name: "peer".to_owned(),
            },
        )
        .unwrap();
    assert!(
        engine
            .handle_wire_message(
                [0x32; 32],
                WireMessage::Hello {
                    version: 99,
                    capabilities: 0,
                    device_name: "peer".to_owned(),
                },
            )
            .is_err()
    );

    engine.fs().insert_file("/send/ok.bin", b"payload".to_vec());
    let sent = engine
        .send(
            &[PathBuf::from("/send/ok.bin")],
            Some([0x32; 32]),
            None,
            false,
        )
        .await
        .unwrap();
    let oid = parse_hex_offer_id(&sent.transfer_id);
    engine
        .handle_wire_message(
            [0x32; 32],
            WireMessage::OfferReply {
                offer_id: oid,
                kind: OfferReplyKind::Defer,
            },
        )
        .unwrap();
    engine
        .handle_wire_message(
            [0x32; 32],
            WireMessage::OfferReply {
                offer_id: oid,
                kind: OfferReplyKind::Decline {
                    reason: "busy".to_owned(),
                },
            },
        )
        .unwrap();
    assert!(matches!(
        engine.offer_state(&oid),
        Some(OfferState::Declined { .. })
    ));
}

#[test]
fn real_fs_clock_and_endpoint_id_parsing() {
    // parse_endpoint_id valid + invalid
    let hex_id = "ab".repeat(32);
    assert_eq!(parse_endpoint_id(&hex_id).unwrap(), [0xAB; 32]);
    assert!(parse_endpoint_id("short").is_err());
    assert!(parse_endpoint_id(&"zz".repeat(32)).is_err());

    // SystemClock and RealFs coverage
    assert!(SystemClock.now_unix() > 0);
    let base = std::env::temp_dir().join(format!("arc-core-realfs-{}", std::process::id()));
    let sub = base.join("nested");
    RealFs.create_dir_all(&sub).unwrap();
    assert!(RealFs.exists(&sub));
    let sample = sub.join("sample.txt");
    std::fs::write(&sample, b"hello").unwrap();
    assert_eq!(RealFs.scan_path(&sample).unwrap().len(), 1);
    assert!(RealFs.available_space(&sub).unwrap() > 0);
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn multi_path_send_rejects_colliding_basenames_and_propagates_lan_only() {
    let sender = make_engine(0x41);
    sender.fs().insert_file("/dir_a/dup.txt", b"aaa".to_vec());
    sender.fs().insert_file("/dir_b/dup.txt", b"bbb".to_vec());

    let err = sender
        .send(
            &[
                PathBuf::from("/dir_a/dup.txt"),
                PathBuf::from("/dir_b/dup.txt"),
            ],
            None,
            None,
            false,
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        CoreError::Safety(arc_safety::SafetyError::InvalidPath(_))
    ));

    // Verify lan_only propagates on outbound cancel and on transport-level lan_only decline.
    sender.fs().insert_file("/dir_a/unique.txt", b"ok".to_vec());
    let receiver = ArcEngine::new(
        FakeTransport::new([0x42; 32]),
        sender.data_plane().clone(),
        FakeClock::new(10_000),
        FakeFs::new(10_000_000),
        RecordingEventSink::new(),
    );
    receiver.transport().set_lan_only(true);

    let sent = sender
        .send(
            &[PathBuf::from("/dir_a/unique.txt")],
            Some(receiver.endpoint_id()),
            None,
            true,
        )
        .await
        .unwrap();
    let sent_offer_wire = sender.transport().sent_wires().pop().unwrap();
    assert!(sent_offer_wire.lan_only);
    let WireMessage::Offer(summary) = sent_offer_wire.message else {
        panic!("expected Offer");
    };
    let offer_id = summary.offer_id;

    // Outbound cancel_offer propagates lan_only=true and revokes share on DataPlane.
    sender.cancel(&sent.transfer_id).await.unwrap();
    let cancel_wire = sender.transport().sent_wires().pop().unwrap();
    assert!(cancel_wire.lan_only);
    assert!(matches!(cancel_wire.message, WireMessage::Cancel { .. }));
    assert!(
        sender
            .data_plane()
            .revoked_shares()
            .contains(&summary.root_hash)
    );

    // Inbound decline on a lan_only transport propagates lan_only=true.
    receiver
        .receive_offer(sender.endpoint_id(), summary)
        .unwrap();
    receiver.decline_offer(offer_id, "no").await.unwrap();
    let decline_wire = receiver.transport().sent_wires().pop().unwrap();
    assert!(decline_wire.lan_only);
}
