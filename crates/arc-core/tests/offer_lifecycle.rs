#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Offer replies, repeat sends, interruption and restart recovery between two engines.

use std::path::PathBuf;
use std::sync::Arc;

use arc_core::fakes::{FakeClock, FakeDataPlane, FakeFs, FakeTransport, RecordingEventSink};
use arc_core::{ArcEngine, ArcStore, CoreError, HistoryStatus, OfferState, encode_hex};
use arc_proto::{OfferReplyKind, OfferSummary, WireMessage};

type Engine = ArcEngine<FakeTransport, FakeDataPlane, FakeClock, FakeFs, RecordingEventSink>;

fn engine(id_byte: u8, data_plane: FakeDataPlane) -> Engine {
    ArcEngine::new(
        FakeTransport::new([id_byte; 32]),
        data_plane,
        FakeClock::new(10_000),
        FakeFs::new(100_000_000),
        RecordingEventSink::new(),
    )
}

fn temp_store(label: &str) -> (PathBuf, Arc<ArcStore>) {
    let dir = std::env::temp_dir().join(format!("arc-lifecycle-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(ArcStore::open(dir.join("arc.redb")).unwrap());
    (dir, store)
}

/// Sends `/share/file.bin` from `sender` to `receiver` and returns the offer that went out.
async fn offer(sender: &Engine, receiver: &Engine) -> OfferSummary {
    sender
        .send(
            &[PathBuf::from("/share/file.bin")],
            Some(receiver.endpoint_id()),
            None,
            false,
        )
        .await
        .unwrap();
    let wire = sender.transport().sent_wires().pop().unwrap();
    let WireMessage::Offer(summary) = wire.message else {
        panic!("expected an offer");
    };
    summary
}

fn pair() -> (Engine, Engine) {
    let sender = engine(1, FakeDataPlane::new());
    let receiver = engine(2, sender.data_plane().clone());
    sender.fs().insert_file("/share/file.bin", vec![7u8; 64]);
    (sender, receiver)
}

#[tokio::test]
async fn sender_learns_the_outcome_and_can_offer_the_same_file_again() {
    let (sender, receiver) = pair();
    let first = offer(&sender, &receiver).await;
    receiver
        .receive_offer(sender.endpoint_id(), first.clone())
        .unwrap();
    receiver
        .accept_offer(first.offer_id, None, &PathBuf::from("/recv"))
        .await
        .unwrap();

    let report = receiver.transport().sent_wires().pop().unwrap().message;
    assert_eq!(
        report,
        WireMessage::OfferReply {
            offer_id: first.offer_id,
            kind: OfferReplyKind::Completed,
        }
    );
    sender
        .handle_wire_message(receiver.endpoint_id(), report)
        .unwrap();
    assert_eq!(
        sender.offer_state(&first.offer_id),
        Some(OfferState::Complete)
    );

    let second = offer(&sender, &receiver).await;
    assert_ne!(second.offer_id, first.offer_id);
}

#[tokio::test]
async fn only_the_offer_peer_may_answer_or_cancel_it() {
    let (sender, receiver) = pair();
    let sent = offer(&sender, &receiver).await;
    let stranger = [9u8; 32];

    for message in [
        WireMessage::OfferReply {
            offer_id: sent.offer_id,
            kind: OfferReplyKind::Accept { selection: None },
        },
        WireMessage::Cancel {
            offer_id: sent.offer_id,
        },
    ] {
        let err = sender.handle_wire_message(stranger, message).unwrap_err();
        assert!(matches!(err, CoreError::OfferNotFound { .. }));
    }
    assert_eq!(
        sender.offer_state(&sent.offer_id),
        Some(OfferState::Delivered)
    );
}

#[tokio::test]
async fn pending_offers_come_back_after_a_restart_until_finished() {
    let (dir, store) = temp_store("restore");
    let (sender, receiver) = pair();
    let receiver = receiver.with_store(Arc::clone(&store));
    let sent = offer(&sender, &receiver).await;
    receiver
        .receive_offer(sender.endpoint_id(), sent.clone())
        .unwrap();

    let restarted = engine(2, sender.data_plane().clone()).with_store(Arc::clone(&store));
    assert_eq!(restarted.restore_pending_offers().unwrap(), 1);
    restarted
        .decline_offer(sent.offer_id, "no thanks")
        .await
        .unwrap();
    assert_eq!(store.list_pending_offers().unwrap(), Vec::new());

    drop((receiver, restarted, store));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn cancelling_a_pending_offer_tells_the_peer() {
    let (dir, store) = temp_store("cancel");
    let (sender, receiver) = pair();
    let sender = sender.with_store(Arc::clone(&store));
    let sent = offer(&sender, &receiver).await;

    let id = encode_hex(&sent.offer_id);
    assert_eq!(sender.cancel(&id).await.unwrap().state, "cancelled");
    assert_eq!(
        sender.transport().sent_wires().pop().unwrap().message,
        WireMessage::Cancel {
            offer_id: sent.offer_id
        }
    );
    assert!(
        sender
            .list_history(10)
            .unwrap()
            .iter()
            .all(|h| h.status != HistoryStatus::Completed)
    );

    drop((sender, store));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_undelivered_offer_can_be_delivered_later() {
    let (sender, receiver) = pair();
    sender
        .transport()
        .set_send_failure(Some("peer offline".to_owned()));
    let err = sender
        .send(
            &[PathBuf::from("/share/file.bin")],
            Some(receiver.endpoint_id()),
            None,
            false,
        )
        .await
        .unwrap_err();
    let CoreError::Undelivered { offer, .. } = err else {
        panic!("expected an undelivered offer, got {err}");
    };
    assert_ne!(offer.root_hash, [0u8; 32]);

    assert!(sender.queue_outbound(receiver.endpoint_id(), &offer));
    sender.mark_offer_delivered(&offer.offer_id);
    receiver
        .receive_offer(sender.endpoint_id(), (*offer).clone())
        .unwrap();
    receiver
        .accept_offer(offer.offer_id, None, &PathBuf::from("/recv"))
        .await
        .unwrap();
    let report = receiver.transport().sent_wires().pop().unwrap().message;
    sender
        .handle_wire_message(receiver.endpoint_id(), report)
        .unwrap();
    assert_eq!(
        sender.offer_state(&offer.offer_id),
        Some(OfferState::Complete)
    );
}

#[tokio::test]
async fn offer_reply_variants_and_peer_cancel_update_state_and_history() {
    let (dir, store) = temp_store("reply-variants");
    let (sender, receiver) = pair();
    let sender = sender.with_store(Arc::clone(&store));
    let receiver = receiver.with_store(Arc::clone(&store));

    // 1. Defer keeps the offer delivered, then Failed transitions it to Failed.
    let o1 = offer(&sender, &receiver).await;
    sender
        .handle_wire_message(
            receiver.endpoint_id(),
            WireMessage::OfferReply {
                offer_id: o1.offer_id,
                kind: OfferReplyKind::Defer,
            },
        )
        .unwrap();
    assert_eq!(
        sender.offer_state(&o1.offer_id),
        Some(OfferState::Delivered)
    );

    sender
        .handle_wire_message(
            receiver.endpoint_id(),
            WireMessage::OfferReply {
                offer_id: o1.offer_id,
                kind: OfferReplyKind::Failed {
                    reason: "disk full".to_owned(),
                },
            },
        )
        .unwrap();
    assert!(matches!(
        sender.offer_state(&o1.offer_id),
        Some(OfferState::Failed { .. })
    ));

    // 2. Peer Accept transitions outbound offer to Accepted, then Cancel cancels inbound.
    let o2 = offer(&sender, &receiver).await;
    receiver
        .receive_offer(sender.endpoint_id(), o2.clone())
        .unwrap();
    sender
        .handle_wire_message(
            receiver.endpoint_id(),
            WireMessage::OfferReply {
                offer_id: o2.offer_id,
                kind: OfferReplyKind::Accept {
                    selection: Some(vec![0]),
                },
            },
        )
        .unwrap();
    assert_eq!(
        sender.offer_state(&o2.offer_id),
        Some(OfferState::Accepted {
            selection: Some(vec![0]),
        })
    );

    receiver
        .handle_wire_message(
            sender.endpoint_id(),
            WireMessage::Cancel {
                offer_id: o2.offer_id,
            },
        )
        .unwrap();
    assert_eq!(
        receiver.offer_state(&o2.offer_id),
        Some(OfferState::Cancelled)
    );

    // 3. Decline reply records Declined on sender, and list_transfers includes active entries.
    let o3 = offer(&sender, &receiver).await;
    sender
        .handle_wire_message(
            receiver.endpoint_id(),
            WireMessage::OfferReply {
                offer_id: o3.offer_id,
                kind: OfferReplyKind::Decline {
                    reason: "busy".to_owned(),
                },
            },
        )
        .unwrap();
    assert!(matches!(
        sender.offer_state(&o3.offer_id),
        Some(OfferState::Declined { .. })
    ));
    assert_ne!(sender.transfer_snapshots().len(), 0);

    // 4. Accepting an unknown offer returns OfferNotFound.
    let missing = receiver
        .accept_offer([0xFE; 16], None, &PathBuf::from("/recv"))
        .await
        .unwrap_err();
    assert!(matches!(missing, CoreError::OfferNotFound { .. }));

    drop((sender, receiver, store));
    let _ = std::fs::remove_dir_all(dir);
}
