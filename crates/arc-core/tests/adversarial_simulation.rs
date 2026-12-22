#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]
//! Phase 10 deterministic adversarial & fault-injection simulations.
//!
//! Exercises multi-seed offer storms, out-of-order races, crash/restart recovery across clock-skew
//! boundaries, unknown-peer floods, mid-flight revocation, and disk-full auto-accept rejection
//! with zero wall-clock dependencies.

use std::path::PathBuf;
use std::sync::Arc;

use arc_core::fakes::{FakeClock, FakeDataPlane, FakeFs, FakeTransport, RecordingEventSink};
use arc_core::{
    ArcEngine, ArcStore, AutoAcceptRule, CoreError, InboundInsertOutcome, OUTBOX_BACKOFF_CAP_SECS,
    OfferAction, OfferState, OutboxItem, OutboxQueue, PeerTrustSnapshot, PendingOfferStore,
    PolicyConfig, PolicyDecision, PolicyEvalInput, UnknownRateLimiter, evaluate_offer_policy,
    next_backoff_secs,
};
use arc_proto::{DEFAULT_CLOCK_SKEW_SECS, OfferSummary, Ticket};
use tempfile::tempdir;

fn prng_next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state
}

fn summary_for(id_byte: u8, bytes: u64, expires_at_unix: u64, name: &str) -> OfferSummary {
    OfferSummary {
        offer_id: [id_byte; 16],
        root_hash: [id_byte.wrapping_mul(7).wrapping_add(3); 32],
        file_count: 1,
        total_bytes: bytes,
        top_names: vec![name.to_owned()],
        note: None,
        expires_at_unix,
    }
}

#[test]
fn seeded_out_of_order_offer_storms_preserve_single_winner_invariants() {
    for seed in 1_u64..=64 {
        let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut store = PendingOfferStore::new();
        let now = 10_000_u64;

        // Enqueue 12 distinct offers with staggered expiries, interleaved with duplicate replays.
        for idx in 1_u8..=12 {
            let peer = [idx; 32];
            let exp = now + 600 * u64::from(idx);
            let summary = summary_for(idx, 1024 * u64::from(idx), exp, "doc.pdf");
            let first = store.insert_inbound(peer, summary.clone(), now).unwrap();
            assert!(matches!(first, InboundInsertOutcome::Inserted { .. }));

            // Duplicate inbound replay from same peer & root_hash must never double-insert.
            let dup = store.insert_inbound(peer, summary, now + 1).unwrap();
            assert_eq!(dup, InboundInsertOutcome::Duplicate);
        }

        // Apply randomized competing transitions (accept, decline, cancel, expire) to each offer.
        for idx in 1_u8..=12 {
            let oid = [idx; 16];
            let exp = now + 600 * u64::from(idx);
            let mut left_pending = 0_u32;
            let mut order = [0_u8, 1, 2, 3];
            for i in (1..order.len()).rev() {
                let j =
                    usize::try_from(prng_next(&mut rng) % u64::try_from(i + 1).unwrap()).unwrap();
                order.swap(i, j);
            }

            for action in order {
                let was_pending = store
                    .get(&oid)
                    .is_some_and(|r| r.state == OfferState::Pending);
                let res = match action {
                    0 => store.transition(&oid, OfferState::Accepted { selection: None }, now + 10),
                    1 => store.transition(
                        &oid,
                        OfferState::Declined {
                            reason: "busy".to_owned(),
                        },
                        now + 10,
                    ),
                    2 => store.transition(&oid, OfferState::Cancelled, now + 10),
                    _ => {
                        let _ = store.sweep_expired(exp);
                        let is_expired = store
                            .get(&oid)
                            .is_some_and(|r| r.state == OfferState::Expired);
                        if was_pending && is_expired {
                            left_pending += 1;
                        }
                        continue;
                    }
                };
                if was_pending && res.is_ok() {
                    left_pending += 1;
                }
            }
            assert_eq!(
                left_pending, 1,
                "seed={seed} offer={idx}: exits={left_pending}"
            );
            let rec = store.get(&oid).unwrap();
            assert_ne!(rec.state, OfferState::Pending);
            // Terminal states must never accept any further transition.
            if matches!(
                rec.state,
                OfferState::Declined { .. } | OfferState::Cancelled | OfferState::Expired
            ) {
                assert!(
                    store
                        .transition(&oid, OfferState::Accepted { selection: None }, now + 20)
                        .is_err()
                );
            }
        }
    }
}

#[test]
fn crash_restart_preserves_pending_offers_outbox_and_enforces_clock_skew() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("sim.redb");
    let store = Arc::new(ArcStore::open(db_path).unwrap());

    let clock = FakeClock::new(100_000);
    let transport = FakeTransport::new([0x44; 32]);
    let data = FakeDataPlane::new();
    let fs = FakeFs::new(100_000_000);
    let events = RecordingEventSink::new();

    let engine = ArcEngine::new(
        transport.clone(),
        data.clone(),
        clock,
        fs.clone(),
        events.clone(),
    )
    .with_store(Arc::clone(&store));

    // Record a pending offer and an outbox item before simulated crash.
    let offer_id = [0x55; 16];
    let summary = summary_for(0x55, 4096, 100_500, "report.pdf");
    let action = engine
        .receive_offer([0x12; 32], summary)
        .expect("offer insert");
    assert_eq!(action, OfferAction::Pending(offer_id));

    let mut outbox = OutboxQueue::with_seed(1337);
    outbox
        .enqueue(
            OutboxItem {
                to_identity: [0x99; 32],
                target_endpoints: vec![[0x88; 32]],
                source_paths: vec![PathBuf::from("/tmp/outbox.bin")],
                summary: summary_for(0x66, 2048, 100_500, "outbox.bin"),
                attempts: 0,
                next_retry_unix: 100_000,
                created_at_unix: 100_000,
            },
            Some(&store),
        )
        .unwrap();

    // Verify bounded backoff across 32 retries.
    for attempt in 0..32 {
        let backoff = next_backoff_secs(attempt, 1337);
        assert!((1..=OUTBOX_BACKOFF_CAP_SECS).contains(&backoff));
    }

    // Simulate process crash and restart with a fresh engine sharing the same redb store.
    drop(engine);
    drop(outbox);

    let restarted = ArcEngine::new(transport, data, FakeClock::new(100_250), fs, events)
        .with_store(Arc::clone(&store));
    let restored = restarted.restore_pending_offers().unwrap();
    assert_eq!(restored, 1);
    assert_eq!(restarted.offer_state(&offer_id), Some(OfferState::Pending));

    // Advance past expiry and confirm outbox sweep clears expired entries cleanly.
    let mut reloaded_outbox = OutboxQueue::load_from_store(&store, 1337).unwrap();
    assert_eq!(reloaded_outbox.len(), 1);
    let expired = reloaded_outbox
        .sweep_expired(101_000, Some(&store))
        .unwrap();
    assert_eq!(expired.len(), 1);
    assert!(reloaded_outbox.is_empty());

    // Validate ticket clock-skew tolerance boundary (`E17`).
    let ticket = Ticket {
        endpoint_id: [0x44; 32],
        root_hash: [0x77; 32],
        file_name: "skew.bin".to_owned(),
        total_bytes: 512,
        expires_at_unix: 100_500,
    };
    let encoded = ticket.encode().unwrap();
    // 100 seconds past expiry: rejected with 0 skew, accepted within DEFAULT_CLOCK_SKEW_SECS.
    assert!(Ticket::decode(&encoded, 100_600).is_err());
    assert!(Ticket::decode_with_skew(&encoded, 100_600, DEFAULT_CLOCK_SKEW_SECS).is_ok());
    // Beyond clock-skew window: always rejected.
    assert!(
        Ticket::decode_with_skew(
            &encoded,
            100_500 + DEFAULT_CLOCK_SKEW_SECS + 1,
            DEFAULT_CLOCK_SKEW_SECS
        )
        .is_err()
    );
}

#[test]
fn adversarial_unknown_flood_rate_limits_50_peers() {
    let mut limiter = UnknownRateLimiter::default();
    let cfg = PolicyConfig::default();
    let now = 50_000_u64;

    // 50 distinct unknown flooding peers each send 5 rapid offers: first 3 pass, last 2 rate-limited.
    let mut allowed = 0_u32;
    let mut rate_limited = 0_u32;
    for peer_id in 1_u8..=50 {
        let peer = [peer_id; 32];
        for seq in 0_u8..5 {
            let summary = summary_for(seq, 1024, now + 3600, "spam.bin");
            let decision = evaluate_offer_policy(
                &PolicyEvalInput {
                    peer,
                    summary: &summary,
                    trust: &PeerTrustSnapshot::default(),
                    pending_total: 0,
                    pending_from_peer: 0,
                    available_dest_bytes: 10_000_000,
                    hour_utc: 12,
                    config: &cfg,
                    now_unix: now + u64::from(seq),
                },
                &mut limiter,
            );
            match decision {
                PolicyDecision::PendingNotify => allowed += 1,
                PolicyDecision::RejectRateLimited => rate_limited += 1,
                other => panic!("unexpected policy decision for unknown flood: {other:?}"),
            }
        }
    }
    assert_eq!(allowed, 150);
    assert_eq!(rate_limited, 100);
}

#[test]
fn mid_flight_revocation_and_disk_exhaustion_override_auto_accept() {
    let mut limiter = UnknownRateLimiter::default();
    let cfg = PolicyConfig::default();
    let now = 50_000_u64;

    // Trusted contact auto-accepts when disk space is healthy, rejects on disk exhaustion (`H13`),
    // and drops silently the instant it is revoked.
    let trusted_peer = [0xFA; 32];
    let mut trust = PeerTrustSnapshot {
        is_known: true,
        is_blocked_or_revoked: false,
        fully_trusted: true,
        auto_accept: Some(AutoAcceptRule {
            max_bytes: 10_000_000,
            allowed_extensions: vec!["bin".to_owned()],
            dest_dir: None,
        }),
    };
    let big = summary_for(0xFB, 1_000_000, now + 3600, "model.bin");

    let ok_dec = evaluate_offer_policy(
        &PolicyEvalInput {
            peer: trusted_peer,
            summary: &big,
            trust: &trust,
            pending_total: 0,
            pending_from_peer: 0,
            available_dest_bytes: 5_000_000,
            hour_utc: 12,
            config: &cfg,
            now_unix: now,
        },
        &mut limiter,
    );
    assert!(matches!(ok_dec, PolicyDecision::AutoAccept { .. }));

    let low_disk = evaluate_offer_policy(
        &PolicyEvalInput {
            peer: trusted_peer,
            summary: &big,
            trust: &trust,
            pending_total: 0,
            pending_from_peer: 0,
            available_dest_bytes: 1_000_000, // exact size leaves < 5% headroom
            hour_utc: 12,
            config: &cfg,
            now_unix: now + 1,
        },
        &mut limiter,
    );
    assert!(matches!(
        low_disk,
        PolicyDecision::AutoAcceptInsufficientSpace { .. }
    ));

    // Mid-flight revocation immediately overrides auto-accept and silently drops.
    trust.is_blocked_or_revoked = true;
    let revoked_dec = evaluate_offer_policy(
        &PolicyEvalInput {
            peer: trusted_peer,
            summary: &big,
            trust: &trust,
            pending_total: 0,
            pending_from_peer: 0,
            available_dest_bytes: 50_000_000,
            hour_utc: 12,
            config: &cfg,
            now_unix: now + 2,
        },
        &mut limiter,
    );
    assert_eq!(revoked_dec, PolicyDecision::DropSilent);

    // Ensure duplicate accept/decline against nonexistent offers never panic.
    let mut offers = PendingOfferStore::new();
    assert!(matches!(
        offers.transition(&[0xEE; 16], OfferState::Cancelled, now),
        Err(CoreError::OfferNotFound { .. })
    ));
}
