#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use arc_core::{
    CoreError, DECLINE_COOLDOWN_SECS, InboundInsertOutcome, MAX_PENDING_OFFERS, OfferState,
    PendingOfferStore,
};
use arc_proto::OfferSummary;
use proptest::prelude::*;

fn make_summary(id_byte: u8, hash_byte: u8, expires_at_unix: u64) -> OfferSummary {
    OfferSummary {
        offer_id: [id_byte; 16],
        root_hash: [hash_byte; 32],
        file_count: 1,
        total_bytes: 128,
        top_names: vec![format!("file_{id_byte}.txt")],
        note: None,
        expires_at_unix,
    }
}

#[test]
fn valid_and_invalid_state_transitions() {
    let mut store = PendingOfferStore::new();
    let peer = [1u8; 32];
    let summary = make_summary(1, 1, 2_000);
    let id = summary.offer_id;

    store.insert_outbound(peer, summary, 1_000).unwrap();
    assert_eq!(store.get(&id).unwrap().state, OfferState::Created);

    store.transition(&id, OfferState::Queued, 1_001).unwrap();
    store.transition(&id, OfferState::Delivered, 1_002).unwrap();
    store.transition(&id, OfferState::Pending, 1_003).unwrap();
    store
        .transition(&id, OfferState::Accepted { selection: None }, 1_004)
        .unwrap();
    store
        .transition(&id, OfferState::Transferring, 1_005)
        .unwrap();
    store.transition(&id, OfferState::Verifying, 1_006).unwrap();
    store.transition(&id, OfferState::Complete, 1_007).unwrap();

    // Terminal state cannot transition anywhere else.
    let err = store
        .transition(&id, OfferState::Cancelled, 1_008)
        .unwrap_err();
    assert!(matches!(
        err,
        CoreError::InvalidStateTransition {
            from: "complete",
            to: "cancelled",
            ..
        }
    ));

    // Illegal jump from Created -> Complete fails deterministically.
    let summary2 = make_summary(2, 2, 2_000);
    let id2 = summary2.offer_id;
    store.insert_outbound(peer, summary2, 1_000).unwrap();
    let err = store
        .transition(&id2, OfferState::Complete, 1_001)
        .unwrap_err();
    assert!(matches!(
        err,
        CoreError::InvalidStateTransition {
            from: "created",
            to: "complete",
            ..
        }
    ));
}

#[test]
fn offer_expiry_and_unknown_offer_errors() {
    let mut store = PendingOfferStore::new();
    let peer = [2u8; 32];

    // Already expired on arrival -> OfferExpired.
    let expired_summary = make_summary(10, 10, 500);
    let err = store
        .insert_inbound(peer, expired_summary, 500)
        .unwrap_err();
    assert!(matches!(err, CoreError::OfferExpired { .. }));

    // Expires while pending.
    let live_summary = make_summary(11, 11, 1_000);
    let id = live_summary.offer_id;
    assert!(matches!(
        store.insert_inbound(peer, live_summary, 900).unwrap(),
        InboundInsertOutcome::Inserted { evicted: None }
    ));

    let err = store
        .transition(&id, OfferState::Accepted { selection: None }, 1_000)
        .unwrap_err();
    assert!(matches!(err, CoreError::OfferExpired { .. }));
    assert_eq!(store.get(&id).unwrap().state, OfferState::Expired);
    assert_eq!(store.pending_len(), 0);

    // Unknown offer ID -> OfferNotFound (A07).
    let missing_err = store
        .transition(&[99u8; 16], OfferState::Cancelled, 1_000)
        .unwrap_err();
    assert!(matches!(missing_err, CoreError::OfferNotFound { .. }));
}

#[test]
fn dedupe_and_decline_cooldown() {
    let mut store = PendingOfferStore::new();
    let peer_a = [3u8; 32];
    let peer_b = [4u8; 32];

    // Same (peer, root_hash) with different offer_id is deduped.
    let s1 = make_summary(1, 42, 5_000);
    let s1_dup_hash = make_summary(2, 42, 5_000);
    assert!(matches!(
        store.insert_inbound(peer_a, s1.clone(), 1_000).unwrap(),
        InboundInsertOutcome::Inserted { .. }
    ));
    assert_eq!(
        store.insert_inbound(peer_a, s1, 1_001).unwrap(),
        InboundInsertOutcome::Duplicate
    );
    assert_eq!(
        store.insert_inbound(peer_a, s1_dup_hash, 1_002).unwrap(),
        InboundInsertOutcome::Duplicate
    );

    // Different peer with same root_hash is accepted independently.
    let s_other_peer = make_summary(3, 42, 5_000);
    assert!(matches!(
        store.insert_inbound(peer_b, s_other_peer, 1_003).unwrap(),
        InboundInsertOutcome::Inserted { .. }
    ));

    // Declined offer enters cooldown for 10 minutes (600s).
    store
        .transition(
            &[1u8; 16],
            OfferState::Declined {
                reason: "busy".to_owned(),
            },
            1_100,
        )
        .unwrap();
    let repeat_during_cooldown = make_summary(4, 42, 5_000);
    assert_eq!(
        store
            .insert_inbound(
                peer_a,
                repeat_during_cooldown,
                1_100 + DECLINE_COOLDOWN_SECS - 1
            )
            .unwrap(),
        InboundInsertOutcome::DeclinedCooldown
    );

    // After cooldown expires, peer_a may offer that root_hash again.
    let repeat_after_cooldown = make_summary(5, 42, 5_000);
    assert!(matches!(
        store
            .insert_inbound(peer_a, repeat_after_cooldown, 1_100 + DECLINE_COOLDOWN_SECS)
            .unwrap(),
        InboundInsertOutcome::Inserted { .. }
    ));
}

#[test]
fn l10_pending_offer_cap_evicts_oldest_and_expired_first() {
    let mut store = PendingOfferStore::new();
    let peer = [7u8; 32];

    // Insert 20 offers: offer 1 expires at 1_500, offers 2..=20 expire at 3_000.
    for i in 1u8..=20u8 {
        let exp = if i == 1 { 1_500 } else { 3_000 };
        let res = store
            .insert_inbound(peer, make_summary(i, i, exp), 1_000)
            .unwrap();
        assert_eq!(res, InboundInsertOutcome::Inserted { evicted: None });
    }
    assert_eq!(store.pending_len(), MAX_PENDING_OFFERS);

    // At t=1_600, offer 1 is expired, so inserting offer 21 sweeps offer 1 without evicting live offers.
    let res = store
        .insert_inbound(peer, make_summary(21, 21, 3_000), 1_600)
        .unwrap();
    assert_eq!(res, InboundInsertOutcome::Inserted { evicted: None });
    assert_eq!(store.pending_len(), MAX_PENDING_OFFERS);
    assert_eq!(store.get(&[1u8; 16]).unwrap().state, OfferState::Expired);
    assert_eq!(store.get(&[2u8; 16]).unwrap().state, OfferState::Pending);

    // Now all 20 are non-expired; inserting offer 22 evicts oldest active offer (offer 2).
    let res = store
        .insert_inbound(peer, make_summary(22, 22, 3_000), 1_601)
        .unwrap();
    assert_eq!(
        res,
        InboundInsertOutcome::Inserted {
            evicted: Some([2u8; 16])
        }
    );
    assert_eq!(store.pending_len(), MAX_PENDING_OFFERS);
    assert_eq!(store.get(&[2u8; 16]).unwrap().state, OfferState::Expired);
}

proptest! {
    #[test]
    fn prop_pending_queue_never_exceeds_cap(
        ops in prop::collection::vec((any::<u8>(), any::<u8>(), 1u64..1_000u64, 0u64..100u64), 1..150)
    ) {
        let mut store = PendingOfferStore::new();
        let peer = [9u8; 32];
        let mut now = 1_000u64;

        for (id_byte, hash_byte, ttl, step) in ops {
            now = now.saturating_add(step);
            let mut summary = make_summary(id_byte, hash_byte, now.saturating_add(ttl));
            // Distinguish offer_ids slightly across iterations while still allowing collisions.
            summary.offer_id[15] = id_byte;
            let _ = store.insert_inbound(peer, summary, now);
            prop_assert!(store.pending_len() <= MAX_PENDING_OFFERS);
            let _ = store.sweep_expired(now);
            prop_assert!(store.pending_len() <= MAX_PENDING_OFFERS);
        }
    }
}
