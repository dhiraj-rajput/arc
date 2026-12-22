#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]
//! Deterministic seeded simulation & policy/outbox/race tests (`F01`–`F05`, `H01`, `H08`, `H12`–`H16`).

use std::path::PathBuf;
use std::sync::Arc;

use arc_core::fakes::{FakeClock, FakeDataPlane, FakeFs, FakeTransport, RecordingEventSink};
use arc_core::{
    ArcEngine, ArcStore, AutoAcceptRule, Clock, CoreError, OUTBOX_BACKOFF_CAP_SECS, OutboxItem,
    OutboxQueue, PeerTrustSnapshot, PolicyConfig, PolicyDecision, PolicyEvalInput, QuietHours,
    UnknownRateLimiter, evaluate_offer_policy, next_backoff_secs,
};
use arc_proto::{OfferSummary, WireMessage};
use tempfile::tempdir;

fn make_summary(offer_id: [u8; 16], bytes: u64, expires_at_unix: u64, name: &str) -> OfferSummary {
    OfferSummary {
        offer_id,
        root_hash: [offer_id[0]; 32],
        file_count: 1,
        total_bytes: bytes,
        top_names: vec![name.to_owned()],
        note: None,
        expires_at_unix,
    }
}

fn step_rng(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1);
    *state
}

#[test]
fn policy_blocking_and_unknown_rate_limit() {
    let mut limiter = UnknownRateLimiter::default();
    let cfg = PolicyConfig::default();
    let summary = make_summary([1u8; 16], 4096, 2_000_000, "pic.png");

    let blocked = PeerTrustSnapshot {
        is_known: true,
        is_blocked_or_revoked: true,
        ..PeerTrustSnapshot::default()
    };
    assert_eq!(
        evaluate_offer_policy(
            &PolicyEvalInput {
                peer: [2u8; 32],
                summary: &summary,
                trust: &blocked,
                pending_total: 0,
                pending_from_peer: 0,
                available_dest_bytes: 1_000_000,
                hour_utc: 12,
                config: &cfg,
                now_unix: 1000,
            },
            &mut limiter,
        ),
        PolicyDecision::DropSilent
    );

    let unknown = PeerTrustSnapshot::default();
    for i in 0..3 {
        assert_eq!(
            evaluate_offer_policy(
                &PolicyEvalInput {
                    peer: [3u8; 32],
                    summary: &summary,
                    trust: &unknown,
                    pending_total: 0,
                    pending_from_peer: 0,
                    available_dest_bytes: 1_000_000,
                    hour_utc: 12,
                    config: &cfg,
                    now_unix: 1000 + i,
                },
                &mut limiter,
            ),
            PolicyDecision::PendingNotify
        );
    }
    assert_eq!(
        evaluate_offer_policy(
            &PolicyEvalInput {
                peer: [3u8; 32],
                summary: &summary,
                trust: &unknown,
                pending_total: 0,
                pending_from_peer: 0,
                available_dest_bytes: 1_000_000,
                hour_utc: 12,
                config: &cfg,
                now_unix: 1005,
            },
            &mut limiter,
        ),
        PolicyDecision::RejectRateLimited
    );
}

#[test]
fn policy_auto_accept_caps_space_and_quiet_hours() {
    let mut limiter = UnknownRateLimiter::default();
    let cfg = PolicyConfig {
        quiet_hours: Some(QuietHours {
            start_hour: 22,
            end_hour: 7,
        }),
        ..PolicyConfig::default()
    };
    let summary = make_summary([1u8; 16], 4096, 2_000_000, "pic.png");

    let trusted_auto = PeerTrustSnapshot {
        is_known: true,
        is_blocked_or_revoked: false,
        fully_trusted: true,
        auto_accept: Some(AutoAcceptRule {
            max_bytes: 10_000,
            allowed_extensions: vec!["png".to_owned()],
            dest_dir: Some("/tmp/trusted".to_owned()),
        }),
    };
    assert_eq!(
        evaluate_offer_policy(
            &PolicyEvalInput {
                peer: [4u8; 32],
                summary: &summary,
                trust: &trusted_auto,
                pending_total: 0,
                pending_from_peer: 0,
                available_dest_bytes: 1_000_000,
                hour_utc: 23,
                config: &cfg,
                now_unix: 2000,
            },
            &mut limiter,
        ),
        PolicyDecision::AutoAccept {
            dest_dir: Some("/tmp/trusted".to_owned()),
            fully_trusted: true,
        }
    );

    let oversized = make_summary([5u8; 16], 20_000, 2_000_000, "pic.png");
    assert_eq!(
        evaluate_offer_policy(
            &PolicyEvalInput {
                peer: [4u8; 32],
                summary: &oversized,
                trust: &trusted_auto,
                pending_total: 0,
                pending_from_peer: 0,
                available_dest_bytes: 1_000_000,
                hour_utc: 14,
                config: &cfg,
                now_unix: 2001,
            },
            &mut limiter,
        ),
        PolicyDecision::PendingNotify
    );

    assert!(matches!(
        evaluate_offer_policy(
            &PolicyEvalInput {
                peer: [4u8; 32],
                summary: &summary,
                trust: &trusted_auto,
                pending_total: 0,
                pending_from_peer: 0,
                available_dest_bytes: 4096,
                hour_utc: 14,
                config: &cfg,
                now_unix: 2002,
            },
            &mut limiter,
        ),
        PolicyDecision::AutoAcceptInsufficientSpace { .. }
    ));

    let regular_known = PeerTrustSnapshot {
        is_known: true,
        ..PeerTrustSnapshot::default()
    };
    assert_eq!(
        evaluate_offer_policy(
            &PolicyEvalInput {
                peer: [6u8; 32],
                summary: &summary,
                trust: &regular_known,
                pending_total: 0,
                pending_from_peer: 0,
                available_dest_bytes: 1_000_000,
                hour_utc: 2,
                config: &cfg,
                now_unix: 2003,
            },
            &mut limiter,
        ),
        PolicyDecision::QueueSilent
    );
}

#[test]
fn outbox_backoff_crash_restart_persistence_and_ttl_h01() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("outbox.redb");
    let store = ArcStore::open(&db_path).unwrap();

    for attempt in 0..12 {
        let d = next_backoff_secs(attempt, 42);
        assert!((1..=OUTBOX_BACKOFF_CAP_SECS).contains(&d));
    }

    let offer_id = [0xAA; 16];
    let mut queue = OutboxQueue::with_seed(99);
    queue
        .enqueue(
            OutboxItem {
                to_identity: [0x11; 32],
                target_endpoints: vec![[0x22; 32]],
                source_paths: vec![PathBuf::from("/tmp/f.bin")],
                summary: make_summary(offer_id, 512, 86_500, "f.bin"),
                attempts: 0,
                next_retry_unix: 100,
                created_at_unix: 100,
            },
            Some(&store),
        )
        .unwrap();

    drop(queue);
    let mut reloaded = OutboxQueue::load_from_store(&store, 99).unwrap();
    assert_eq!(reloaded.len(), 1);
    assert_eq!(reloaded.due_items(100).len(), 1);
    let next_ts = reloaded
        .record_retry_failure(&offer_id, 100, Some(&store))
        .unwrap()
        .unwrap();
    assert!(next_ts > 100);
    assert_eq!(reloaded.due_items(100), Vec::new());

    assert!(reloaded.remove(&offer_id, Some(&store)).unwrap());
    assert!(OutboxQueue::load_from_store(&store, 99).unwrap().is_empty());
}

#[tokio::test]
async fn seeded_offer_simulation_races_cancellation_expiry_and_revocation() {
    let seeds = [
        0x1111_2222_3333_4444_u64,
        0xCAFE_BABE_1234_5678,
        0xDEAD_BEEF_9988_7766,
    ];
    for &seed in &seeds {
        run_seeded_offer_scenario(seed).await;
    }
}

async fn run_seeded_offer_scenario(seed: u64) {
    let mut rng = seed;
    let transport = FakeTransport::new([1u8; 32]);
    let data_plane = FakeDataPlane::new();
    let clock = FakeClock::new(10_000);
    let fs = FakeFs::new(10_000_000);
    let events = RecordingEventSink::new();
    let dir = tempdir().unwrap();
    let store = Arc::new(ArcStore::open(dir.path().join("sim.redb")).unwrap());
    let engine = ArcEngine::new(transport, data_plane, clock, fs, events).with_store(store);

    let sender = [7u8; 32];

    let o1 = [1u8; 16];
    let o2 = [2u8; 16];
    engine
        .handle_wire_message(
            sender,
            WireMessage::Offer(make_summary(o1, 100, 10_500, "a.bin")),
        )
        .unwrap_or_else(|e| panic!("seed={seed}: insert o1 failed: {e}"));
    engine
        .handle_wire_message(
            sender,
            WireMessage::Offer(make_summary(o2, 200, 10_500, "b.bin")),
        )
        .unwrap_or_else(|e| panic!("seed={seed}: insert o2 failed: {e}"));
    assert_eq!(engine.pending_offers().len(), 2);

    engine
        .decline_offer(o1, "no thanks")
        .await
        .unwrap_or_else(|e| panic!("seed={seed}: decline failed: {e}"));
    assert!(
        engine.decline_offer(o1, "again").await.is_err(),
        "seed={seed}: duplicate decline must fail"
    );

    engine
        .handle_wire_message(sender, WireMessage::Cancel { offer_id: o2 })
        .unwrap();
    let accept_cancelled = engine.accept_offer(o2, None, dir.path()).await;
    assert!(
        matches!(
            accept_cancelled,
            Err(CoreError::InvalidStateTransition { .. })
        ),
        "seed={seed}: accepting cancelled offer should fail: {accept_cancelled:?}"
    );

    let o3 = [3u8; 16];
    let expiry_delta = 50 + (step_rng(&mut rng) % 100);
    let expires_at = engine.clock().now_unix() + expiry_delta;
    engine
        .handle_wire_message(
            sender,
            WireMessage::Offer(make_summary(o3, 128, expires_at, "c.bin")),
        )
        .unwrap();
    engine.clock().set(expires_at);
    let accept_expired = engine.accept_offer(o3, None, dir.path()).await;
    assert!(
        matches!(accept_expired, Err(CoreError::OfferExpired { .. })),
        "seed={seed}: offer at exact TTL boundary must expire: {accept_expired:?}"
    );

    let o4 = [4u8; 16];
    engine
        .handle_wire_message(
            sender,
            WireMessage::Offer(make_summary(o4, 256, expires_at + 1000, "d.bin")),
        )
        .unwrap();
    let aborted = engine.revoke_peer_abort_active(&[sender]);
    assert_eq!(aborted, vec![o4], "seed={seed}: revoke should abort o4");
}

#[test]
fn outbox_cancel_for_identity_sweep_expired_and_policy_edges() {
    let dir = tempdir().unwrap();
    let store = ArcStore::open(dir.path().join("outbox2.redb")).unwrap();
    let mut queue = OutboxQueue::with_seed(9);
    assert!(queue.is_empty());

    let id_a = [0xAA; 32];
    let id_b = [0xBB; 32];
    queue
        .enqueue(
            OutboxItem {
                to_identity: id_a,
                target_endpoints: vec![[1u8; 32]],
                source_paths: vec![PathBuf::from("/tmp/a.txt")],
                summary: make_summary([1u8; 16], 100, 500, "a.txt"),
                attempts: 0,
                next_retry_unix: 100,
                created_at_unix: 90,
            },
            Some(&store),
        )
        .unwrap();
    queue
        .enqueue(
            OutboxItem {
                to_identity: id_b,
                target_endpoints: vec![[2u8; 32]],
                source_paths: vec![PathBuf::from("/tmp/b.txt")],
                summary: make_summary([2u8; 16], 200, 150, "b.txt"),
                attempts: 0,
                next_retry_unix: 100,
                created_at_unix: 90,
            },
            Some(&store),
        )
        .unwrap();

    assert_eq!(
        queue.sweep_expired(200, Some(&store)).unwrap(),
        vec![[2u8; 16]]
    );
    assert_eq!(queue.len(), 1);
    assert_eq!(
        queue.cancel_for_identity(&id_a, Some(&store)).unwrap(),
        vec![[1u8; 16]]
    );
    assert!(queue.is_empty());
    assert_eq!(
        queue.record_retry_failure(&[99u8; 16], 300, None).unwrap(),
        None
    );
}

fn eval_with(
    summary: &OfferSummary,
    trust: &PeerTrustSnapshot,
    pending_total: usize,
    pending_from_peer: usize,
    hour_utc: u8,
    cfg: &PolicyConfig,
    limiter: &mut UnknownRateLimiter,
) -> PolicyDecision {
    evaluate_offer_policy(
        &PolicyEvalInput {
            peer: [3u8; 32],
            summary,
            trust,
            pending_total,
            pending_from_peer,
            available_dest_bytes: 1_000_000,
            hour_utc,
            config: cfg,
            now_unix: 100,
        },
        limiter,
    )
}

#[test]
fn policy_same_day_quiet_hours_extension_and_over_cap() {
    let mut limiter = UnknownRateLimiter::default();
    let cfg = PolicyConfig {
        quiet_hours: Some(QuietHours {
            start_hour: 1,
            end_hour: 5,
        }),
        ..PolicyConfig::default()
    };
    let trusted_ext = PeerTrustSnapshot {
        is_known: true,
        is_blocked_or_revoked: false,
        fully_trusted: false,
        auto_accept: Some(AutoAcceptRule {
            max_bytes: 10_000,
            allowed_extensions: vec!["png".to_owned()],
            dest_dir: None,
        }),
    };
    let exe = make_summary([3u8; 16], 500, 1_000_000, "script.exe");
    let big = make_summary(
        [7u8; 16],
        cfg.max_offer_bytes.saturating_add(1),
        1_000_000,
        "a.png",
    );

    assert_eq!(
        eval_with(&exe, &trusted_ext, 0, 0, 3, &cfg, &mut limiter),
        PolicyDecision::QueueSilent
    );
    assert_eq!(
        eval_with(&exe, &trusted_ext, 0, 0, 12, &cfg, &mut limiter),
        PolicyDecision::PendingNotify
    );
    assert!(matches!(
        eval_with(
            &exe,
            &trusted_ext,
            cfg.max_pending,
            0,
            12,
            &cfg,
            &mut limiter
        ),
        PolicyDecision::RejectOverCap { .. }
    ));
    assert!(matches!(
        eval_with(
            &exe,
            &trusted_ext,
            0,
            cfg.max_per_peer,
            12,
            &cfg,
            &mut limiter
        ),
        PolicyDecision::RejectOverCap { .. }
    ));
    assert!(matches!(
        eval_with(&big, &trusted_ext, 0, 0, 12, &cfg, &mut limiter),
        PolicyDecision::RejectOverCap { .. }
    ));
    assert!(next_backoff_secs(20, 42) <= OUTBOX_BACKOFF_CAP_SECS);
}

#[test]
fn unknown_rate_limiter_prunes_expired_peers() {
    let mut limiter = UnknownRateLimiter::default();
    for i in 0u8..10u8 {
        assert!(limiter.check_and_record([i; 32], 1_000, 3));
    }
    assert_eq!(limiter.tracked_peers(), 10);

    // After 1 hour, all 10 prior peers are evicted when a new peer arrives.
    assert!(limiter.check_and_record([99u8; 32], 1_000 + 3_600, 3));
    assert_eq!(limiter.tracked_peers(), 1);
}
