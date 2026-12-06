#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Cursor;

use arc_proto::{
    MAX_DEVICE_RECORD_BYTES, MAX_MANIFEST_ENTRIES, MAX_NAME_BYTES, MAX_NOTE_BYTES,
    MAX_PAIRING_MSG_BYTES, MAX_TOP_NAMES, OfferReplyKind, OfferSummary, Ticket, WireMessage,
    read_frame, write_frame,
};
use proptest::prelude::*;

fn bounded_str(max_bytes: usize) -> impl Strategy<Value = String> {
    proptest::collection::vec(any::<char>(), 0..=max_bytes).prop_map(move |chars| {
        let mut s = String::new();
        for ch in chars {
            if s.len().saturating_add(ch.len_utf8()) > max_bytes {
                break;
            }
            s.push(ch);
        }
        s
    })
}

fn wire_message_strategy() -> impl Strategy<Value = WireMessage> {
    let hello = (any::<u16>(), any::<u64>(), bounded_str(MAX_NAME_BYTES)).prop_map(
        |(version, capabilities, device_name)| WireMessage::Hello {
            version,
            capabilities,
            device_name,
        },
    );

    let offer = (
        any::<[u8; 16]>(),
        any::<[u8; 32]>(),
        0u64..=u64::try_from(MAX_MANIFEST_ENTRIES).unwrap(),
        any::<u64>(),
        proptest::collection::vec(bounded_str(MAX_NAME_BYTES), 0..=MAX_TOP_NAMES),
        proptest::option::of(bounded_str(MAX_NOTE_BYTES)),
        any::<u64>(),
    )
        .prop_map(
            |(offer_id, root_hash, file_count, total_bytes, top_names, note, expires_at_unix)| {
                WireMessage::Offer(OfferSummary {
                    offer_id,
                    root_hash,
                    file_count,
                    total_bytes,
                    top_names,
                    note,
                    expires_at_unix,
                })
            },
        );

    let reply_kind = prop_oneof![
        proptest::option::of(proptest::collection::vec(any::<usize>(), 0..=64))
            .prop_map(|selection| OfferReplyKind::Accept { selection }),
        bounded_str(MAX_NOTE_BYTES).prop_map(|reason| OfferReplyKind::Decline { reason }),
        Just(OfferReplyKind::Defer),
        Just(OfferReplyKind::Completed),
        bounded_str(MAX_NOTE_BYTES).prop_map(|reason| OfferReplyKind::Failed { reason }),
    ];

    let reply = (any::<[u8; 16]>(), reply_kind)
        .prop_map(|(offer_id, kind)| WireMessage::OfferReply { offer_id, kind });

    let cancel = any::<[u8; 16]>().prop_map(|offer_id| WireMessage::Cancel { offer_id });

    let pair_init = (
        any::<[u8; 16]>(),
        proptest::collection::vec(any::<u8>(), 0..=MAX_PAIRING_MSG_BYTES),
        proptest::collection::vec(any::<u8>(), 0..=MAX_DEVICE_RECORD_BYTES),
    )
        .prop_map(
            |(session_id, cpace_msg, device_record)| WireMessage::PairInit {
                session_id,
                cpace_msg,
                device_record,
            },
        );

    let pair_response = (
        any::<[u8; 16]>(),
        proptest::collection::vec(any::<u8>(), 0..=MAX_PAIRING_MSG_BYTES),
        proptest::collection::vec(any::<u8>(), 0..=MAX_DEVICE_RECORD_BYTES),
        any::<[u8; 32]>(),
    )
        .prop_map(|(session_id, cpace_msg, device_record, confirm_mac)| {
            WireMessage::PairResponse {
                session_id,
                cpace_msg,
                device_record,
                confirm_mac,
            }
        });

    let pair_confirm = (any::<[u8; 16]>(), any::<[u8; 32]>(), any::<bool>()).prop_map(
        |(session_id, confirm_mac, sas_accepted)| WireMessage::PairConfirm {
            session_id,
            confirm_mac,
            sas_accepted,
        },
    );

    let pair_reject = (any::<[u8; 16]>(), bounded_str(MAX_NOTE_BYTES))
        .prop_map(|(session_id, reason)| WireMessage::PairReject { session_id, reason });

    prop_oneof![
        hello,
        offer,
        reply,
        cancel,
        pair_init,
        pair_response,
        pair_confirm,
        pair_reject
    ]
}

fn ticket_strategy() -> impl Strategy<Value = Ticket> {
    (
        any::<[u8; 32]>(),
        any::<[u8; 32]>(),
        bounded_str(MAX_NAME_BYTES),
        any::<u64>(),
        1u64..=u64::MAX,
    )
        .prop_map(
            |(endpoint_id, root_hash, file_name, total_bytes, expires_at_unix)| Ticket {
                endpoint_id,
                root_hash,
                file_name,
                total_bytes,
                expires_at_unix,
            },
        )
}

proptest! {
    #[test]
    fn a15_wire_message_roundtrip(msg in wire_message_strategy()) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let mut wire = Vec::new();
            write_frame(&mut wire, &msg).await.unwrap();
            let mut cursor = Cursor::new(wire);
            let decoded = read_frame(&mut cursor).await.unwrap();
            prop_assert_eq!(decoded, msg);
            Ok(())
        })?;
    }

    #[test]
    fn a15_ticket_roundtrip(ticket in ticket_strategy()) {
        let encoded = ticket.encode().unwrap();
        let decoded = Ticket::decode(&encoded, 0).unwrap();
        prop_assert_eq!(decoded, ticket);
    }
}
