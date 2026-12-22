#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]

//! Phase 2 core tests covering telemetry, concurrency, pause/resume, drift, dedup, verify,
//! and panic isolation.
//!
//! `docs/ARC-PLAN.md` §10.3 catalog IDs covered:
//! - `D08`: Concurrent independent downloads
//! - `D09`: Duplicate concurrent request attachment to single in-flight fetch
//! - `D10`–`D11`: Atomic cancel during verify/publish & idempotent cancel rejection
//! - `D12`: Pause / resume transfer state and persistence
//! - `D13`: Source fingerprint drift rejection on resume
//! - `D18`: Local content-addressed dedup via `ArcStore::find_history_by_hash` + `copy_or_reflink`
//! - `D19`: Monotonic progress % clamped to `0.0..=100.0`
//! - `D20`: Zero-rate stall detection (`stalled: true`, `eta_secs: None`, never `NaN`/`Inf`/negative)
//! - `F07`: 100 concurrent small transfers
//! - `F11`: Panic isolation in spawned transfer tasks
//! - `arc verify`: Intact vs tampered file verification and `list_history`

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use arc_core::fakes::{FakeClock, FakeDataPlane, FakeFs, FakeTransport, RecordingEventSink};
use arc_core::{
    ArcEngine, ArcStore, BoxFuture, CoreError, CoreEvent, DataPlane, EndpointId, EventSink,
    FetchResult, HistoryRecord, HistoryStatus, OfferState, PreparedShare, ProgressFn,
    RateEstimator, RealFs, UploadReport,
};
use arc_proto::{OfferSummary, Ticket};
use arc_safety::ScannedFile;
use proptest::prelude::*;
use tokio::sync::{Barrier, Notify};

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(1);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("arc-core-test-{label}-{pid}-{seq}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn make_engine(
    id_byte: u8,
) -> ArcEngine<FakeTransport, FakeDataPlane, FakeClock, FakeFs, RecordingEventSink> {
    ArcEngine::new(
        FakeTransport::new([id_byte; 32]),
        FakeDataPlane::new(),
        FakeClock::new(10_000),
        FakeFs::new(100_000_000),
        RecordingEventSink::new(),
    )
}

#[derive(Debug)]
struct ControlledInner {
    fetch_calls: AtomicUsize,
    entered: Notify,
    release: Notify,
    panic_first: AtomicUsize,
    inner: FakeDataPlane,
}

#[derive(Debug, Clone)]
struct ControlledDataPlane(Arc<ControlledInner>);

impl ControlledDataPlane {
    fn new(inner: FakeDataPlane) -> Self {
        Self(Arc::new(ControlledInner {
            fetch_calls: AtomicUsize::new(0),
            entered: Notify::new(),
            release: Notify::new(),
            panic_first: AtomicUsize::new(0),
            inner,
        }))
    }

    fn set_panic_next(&self) {
        self.0.panic_first.store(1, Ordering::SeqCst);
    }

    fn fetch_count(&self) -> usize {
        self.0.fetch_calls.load(Ordering::SeqCst)
    }

    fn inner(&self) -> &FakeDataPlane {
        &self.0.inner
    }

    fn entered(&self) -> &Notify {
        &self.0.entered
    }

    fn release(&self) -> &Notify {
        &self.0.release
    }
}

impl DataPlane for ControlledDataPlane {
    fn send_file(
        &self,
        files: Vec<ScannedFile>,
        lan_only: bool,
    ) -> BoxFuture<'_, Result<PreparedShare, CoreError>> {
        self.0.inner.send_file(files, lan_only)
    }

    fn fetch_by_ticket<'a>(
        &'a self,
        ticket: Ticket,
        out_dir: PathBuf,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<FetchResult, CoreError>> {
        Box::pin(async move {
            self.0.fetch_calls.fetch_add(1, Ordering::SeqCst);
            self.0.entered.notify_waiters();
            self.0.release.notified().await;
            assert!(
                self.0.panic_first.swap(0, Ordering::SeqCst) != 1,
                "simulated data plane panic (F11)"
            );
            self.0
                .inner
                .fetch_by_ticket(ticket, out_dir, progress)
                .await
        })
    }

    fn fetch_offer<'a>(
        &'a self,
        peer: EndpointId,
        summary: OfferSummary,
        selection: Option<Vec<usize>>,
        out_dir: PathBuf,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<FetchResult, CoreError>> {
        Box::pin(async move {
            self.0.fetch_calls.fetch_add(1, Ordering::SeqCst);
            self.0.entered.notify_waiters();
            self.0.release.notified().await;
            self.0
                .inner
                .fetch_offer(peer, summary, selection, out_dir, progress)
                .await
        })
    }
}

#[test]
fn telemetry_ewma_progress_clamping_and_stall_eta_d19_d20() {
    let mut est = RateEstimator::with_start_ms(0);
    // Initial zero-rate state is stalled and has no ETA (D20).
    assert!(est.is_stalled());
    assert_eq!(est.throughput_bps(), 0);
    assert_eq!(est.eta_secs(0, 10_000), None);

    // 2000 bytes in 1000 ms => 2000 B/s.
    est.record(2_000, 10_000, 1_000);
    assert!(!est.is_stalled());
    assert_eq!(est.throughput_bps(), 2_000);
    assert_eq!(est.progress_pct(), 20.0);
    assert_eq!(est.eta_secs(2_000, 10_000), Some(4));

    // Regressing byte count must remain monotonic (D19).
    est.record(1_000, 10_000, 1_500);
    assert_eq!(est.progress_pct(), 20.0);

    // Repeated 0-byte intervals decay EWMA to 0 and mark stalled (D20).
    for step in 2..=60 {
        est.record(2_000, 10_000, step * 1_000);
    }
    assert_eq!(est.throughput_bps(), 0);
    assert!(est.is_stalled());
    assert_eq!(est.eta_secs(2_000, 10_000), None);

    let snap = est.snapshot("tx-1", "transferring", 2_000, 10_000, 2);
    assert!(snap.stalled);
    assert_eq!(snap.eta_secs, None);
    assert_eq!(snap.throughput_bps, 0);
    assert_eq!(snap.chunks_verified, 2);

    // Zero-byte total file clamps cleanly to 100.0% without NaN/Inf (D19, D20).
    let mut empty = RateEstimator::new();
    empty.record(0, 0, 100);
    assert_eq!(empty.progress_pct(), 100.0);
    assert_eq!(empty.eta_secs(0, 0), Some(0));
    let empty_snap = empty.snapshot("tx-empty", "complete", 0, 0, 0);
    assert!(!empty_snap.stalled);
    assert_eq!(empty_snap.eta_secs, Some(0));
    assert_eq!(empty_snap.progress_pct(), 100.0);

    // Overflowing bytes > total clamps to 100.0% (D19).
    let mut over = RateEstimator::new();
    over.record(500, 100, 1_000);
    assert_eq!(over.progress_pct(), 100.0);
}

proptest! {
    #[test]
    fn telemetry_progress_is_always_monotonic_and_clamped_d19_d20(
        samples in prop::collection::vec((0u64..100_000, 1u64..1_000), 1..40),
        total in 0u64..50_000,
    ) {
        let mut est = RateEstimator::with_start_ms(0);
        let mut t = 0u64;
        let mut prev_pct = 0.0f64;
        for (bytes, dt) in samples {
            t = t.saturating_add(dt);
            est.record(bytes, total, t);
            let pct = est.progress_pct();
            prop_assert!(pct.is_finite());
            prop_assert!((0.0..=100.0).contains(&pct));
            prop_assert!(pct >= prev_pct);
            prev_pct = pct;

            let snap = est.snapshot("prop", "transferring", bytes, total, 0);
            if snap.stalled {
                prop_assert!(snap.eta_secs.is_none());
                prop_assert_eq!(snap.throughput_bps, 0);
            }
        }
    }
}

#[tokio::test]
async fn duplicate_concurrent_ticket_and_offer_attach_to_single_fetch_d09() {
    let fake_dp = FakeDataPlane::new();
    let controlled = ControlledDataPlane::new(fake_dp);
    let sender = make_engine(0xA1);
    sender.fs().insert_file("/src/bundle.bin", vec![9u8; 4096]);
    let sent = sender
        .send(&[PathBuf::from("/src/bundle.bin")], None, None, false)
        .await
        .unwrap();
    let ticket = sent.ticket.unwrap();

    // Share the registered blob in controlled.inner.
    let decoded = Ticket::decode(&ticket, 10_000).unwrap();
    controlled.inner().register_share(
        decoded.root_hash,
        vec![ScannedFile {
            rel_path: PathBuf::from("bundle.bin"),
            abs_path: PathBuf::from("/src/bundle.bin"),
            size: 4096,
            is_dir: false,
        }],
    );

    let receiver = Arc::new(ArcEngine::new(
        FakeTransport::new([0xB1; 32]),
        controlled.clone(),
        FakeClock::new(10_010),
        FakeFs::new(100_000_000),
        RecordingEventSink::new(),
    ));

    let entered = controlled.entered().notified();
    let r1 = Arc::clone(&receiver);
    let t1 = ticket.clone();
    let h1 = tokio::spawn(async move { r1.get_by_ticket(&t1, &PathBuf::from("/out")).await });

    entered.await;

    let r2 = Arc::clone(&receiver);
    let t2 = ticket.clone();
    let h2 = tokio::spawn(async move { r2.get_by_ticket(&t2, &PathBuf::from("/out")).await });
    tokio::task::yield_now().await;

    controlled.release().notify_waiters();

    let res1 = h1.await.unwrap().unwrap();
    let res2 = h2.await.unwrap().unwrap();
    assert_eq!(res1, res2);
    assert_eq!(controlled.fetch_count(), 1);

    // Concurrent duplicate accept_offer calls for the same offer_id also attach to one fetch (D09).
    let offer_id = [0x77u8; 16];
    let summary = OfferSummary {
        offer_id,
        root_hash: decoded.root_hash,
        file_count: 1,
        total_bytes: 4096,
        top_names: vec!["bundle.bin".to_owned()],
        note: None,
        expires_at_unix: 99_999,
    };
    receiver.receive_offer([0xAA; 32], summary).unwrap();

    let entered_offer = controlled.entered().notified();
    let ro1 = Arc::clone(&receiver);
    let ho1 = tokio::spawn(async move {
        ro1.accept_offer(offer_id, None, &PathBuf::from("/out-offer"))
            .await
    });
    entered_offer.await;

    let ro2 = Arc::clone(&receiver);
    let ho2 = tokio::spawn(async move {
        ro2.accept_offer(offer_id, None, &PathBuf::from("/out-offer"))
            .await
    });
    tokio::task::yield_now().await;
    controlled.release().notify_waiters();

    let ores1 = ho1.await.unwrap().unwrap();
    let ores2 = ho2.await.unwrap().unwrap();
    assert_eq!(ores1, ores2);
    assert_eq!(controlled.fetch_count(), 2);
}

#[tokio::test]
async fn concurrent_downloads_and_100_small_transfers_d08_f07() {
    let sender = make_engine(0x31);
    let mut tickets = Vec::with_capacity(100);
    for idx in 0..100usize {
        let p = PathBuf::from(format!("/src/item_{idx}.bin"));
        sender
            .fs()
            .insert_file(&p, vec![u8::try_from(idx % 251).unwrap(); 128 + idx]);
        let res = sender.send(&[p], None, None, false).await.unwrap();
        tickets.push((res.ticket.unwrap(), 128 + idx as u64));
    }

    let receiver = Arc::new(ArcEngine::new(
        FakeTransport::new([0x32; 32]),
        sender.data_plane().clone(),
        FakeClock::new(10_020),
        FakeFs::new(100_000_000),
        RecordingEventSink::new(),
    ));

    let barrier = Arc::new(Barrier::new(100));
    let mut handles = Vec::with_capacity(100);
    for (idx, (ticket, expected_len)) in tickets.into_iter().enumerate() {
        let r = Arc::clone(&receiver);
        let b = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            b.wait().await;
            let out_dir = PathBuf::from(format!("/downloads/{idx}"));
            let outcome = r.get_by_ticket(&ticket, &out_dir).await.unwrap();
            assert_eq!(outcome.bytes_received, expected_len);
            outcome
        }));
    }

    for h in handles {
        let outcome = h.await.unwrap();
        assert_eq!(outcome.files_received, 1);
    }
}

#[tokio::test]
async fn pause_stops_the_download_and_resume_starts_it_again() {
    let sender = make_engine(0x61);
    sender.fs().insert_file("/src/paused.bin", vec![5u8; 256]);
    let ticket = sender
        .send(&[PathBuf::from("/src/paused.bin")], None, None, false)
        .await
        .unwrap()
        .ticket
        .unwrap();
    let decoded = Ticket::decode(&ticket, 10_000).unwrap();
    let controlled = ControlledDataPlane::new(sender.data_plane().clone());
    let receiver = Arc::new(ArcEngine::new(
        FakeTransport::new([0x62; 32]),
        controlled.clone(),
        FakeClock::new(10_020),
        FakeFs::new(100_000_000),
        RecordingEventSink::new(),
    ));

    let entered = controlled.entered().notified();
    let worker = Arc::clone(&receiver);
    let handle =
        tokio::spawn(async move { worker.get_by_ticket(&ticket, Path::new("/out")).await });
    entered.await;

    let id = hex_prefix_16(&decoded.root_hash);
    let entered_again = controlled.entered().notified();
    receiver.pause_transfer(&id).unwrap();
    tokio::task::yield_now().await;
    assert!(!handle.is_finished());

    receiver.resume_transfer(&id).unwrap();
    entered_again.await;
    assert_eq!(controlled.fetch_count(), 2);
    controlled.release().notify_waiters();
    assert_eq!(handle.await.unwrap().unwrap().bytes_received, 256);
}

#[tokio::test]
async fn atomic_cancel_during_flight_and_pause_resume_with_drift_d10_d11_d12_d13() {
    let dir = TestDir::new("cancel-pause-drift");
    let db_path = dir.path().join("arc.redb");
    let store = Arc::new(ArcStore::open(&db_path).unwrap());

    let src_file = dir.path().join("payload.bin");
    fs::write(&src_file, b"original-payload-bytes").unwrap();

    // Pause + drift check on outbound send transfer using RealFs (D12, D13).
    let sender = ArcEngine::new(
        FakeTransport::new([0x41; 32]),
        FakeDataPlane::new(),
        FakeClock::new(10_000),
        RealFs,
        RecordingEventSink::new(),
    )
    .with_store(Arc::clone(&store));
    let send_res = sender
        .send(std::slice::from_ref(&src_file), None, None, false)
        .await
        .unwrap();
    let send_tx_id = send_res.transfer_id.clone();

    let paused_snap = sender.pause_transfer(&send_tx_id).unwrap();
    assert_eq!(paused_snap.state, "paused");

    // Resume succeeds while file is unchanged (D12).
    let resumed_snap = sender.resume_transfer(&send_tx_id).unwrap();
    assert_eq!(resumed_snap.state, "transferring");

    // Pause again, tamper source file on disk, verify resume rejects with SourceDrift (D13).
    sender.pause_transfer(&send_tx_id).unwrap();
    fs::write(&src_file, b"modified-payload-bytes-with-drift").unwrap();
    let drift_err = sender.resume_transfer(&send_tx_id).unwrap_err();
    assert!(matches!(drift_err, CoreError::SourceDrift { .. }));

    // Atomic cancel while paused/in-flight (D10, D11).
    let controlled = ControlledDataPlane::new(FakeDataPlane::new());
    let ticket_str = send_res.ticket.unwrap();
    let decoded = Ticket::decode(&ticket_str, 10_000).unwrap();
    controlled.inner().register_share(
        decoded.root_hash,
        vec![ScannedFile {
            rel_path: PathBuf::from("payload.bin"),
            abs_path: src_file.clone(),
            size: decoded.total_bytes,
            is_dir: false,
        }],
    );

    let receiver = Arc::new(
        ArcEngine::new(
            FakeTransport::new([0x42; 32]),
            controlled.clone(),
            FakeClock::new(10_020),
            FakeFs::new(100_000_000),
            RecordingEventSink::new(),
        )
        .with_store(Arc::clone(&store)),
    );

    let entered = controlled.entered().notified();
    let r_clone = Arc::clone(&receiver);
    let out_dir = dir.path().join("out");
    let t_clone = ticket_str.clone();
    let out_clone = out_dir.clone();
    let handle = tokio::spawn(async move { r_clone.get_by_ticket(&t_clone, &out_clone).await });

    entered.await;
    let rx_tx_id = hex_prefix_16(&decoded.root_hash);
    receiver.pause_transfer(&rx_tx_id).unwrap();
    controlled.release().notify_waiters();
    tokio::task::yield_now().await;

    // Cancel wakes paused transfer and aborts atomically before publish/complete (D10-D11).
    let cancel_snap = receiver.cancel_transfer(&rx_tx_id).unwrap();
    assert_eq!(cancel_snap.state, "cancelled");

    // Repeating cancel returns AlreadyCancelled.
    let second_cancel = receiver.cancel_transfer(&rx_tx_id).unwrap_err();
    assert!(matches!(second_cancel, CoreError::AlreadyCancelled { .. }));

    let get_err = handle.await.unwrap().unwrap_err();
    assert!(matches!(get_err, CoreError::Cancelled));
    assert!(
        !receiver
            .events()
            .events()
            .iter()
            .any(|ev| matches!(ev, CoreEvent::TransferComplete { .. }))
    );

    // Cancelled transfer was recorded in history.
    let history = receiver.list_history(10).unwrap();
    assert!(
        history
            .iter()
            .any(|h| h.transfer_id == rx_tx_id && h.status == HistoryStatus::Cancelled)
    );
}

#[tokio::test]
async fn local_dedup_and_verify_intact_vs_tampered_and_history_d18() {
    let dir = TestDir::new("dedup-verify");
    let store = Arc::new(ArcStore::open(dir.path().join("state.redb")).unwrap());
    let engine = make_engine(0x51).with_store(Arc::clone(&store));

    let payload = b"verified-content-for-dedup-and-verify";
    let expected_hash = *blake3::hash(payload).as_bytes();
    let received_path = dir.path().join("recv").join("doc.txt");
    fs::create_dir_all(received_path.parent().unwrap()).unwrap();
    fs::write(&received_path, payload).unwrap();

    store
        .append_history(
            &HistoryRecord {
                transfer_id: "tx-hist-1".to_owned(),
                peer_id: "aa".repeat(32),
                file_name: "doc.txt".to_owned(),
                dest_path: received_path.clone(),
                total_bytes: payload.len() as u64,
                root_hash: expected_hash,
                status: HistoryStatus::Completed,
                completed_at_unix: 10_005,
                error_reason: None,
                files: Vec::new(),
            },
            10_005,
        )
        .unwrap();

    // History listing returns newest-first bounded by limit.
    let history = engine.list_history(10).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].transfer_id, "tx-hist-1");

    // `arc verify` passes on intact file.
    let ok_outcome = engine.verify_received_file(&received_path).unwrap();
    assert!(ok_outcome.ok);
    assert_eq!(ok_outcome.expected_hash, ok_outcome.actual_hash);
    assert_eq!(ok_outcome.bytes, payload.len() as u64);

    // Local dedup finds matching hash in history and copies/reflinks into new out_dir (D18).
    let dedup_dir = dir.path().join("dedup_out");
    let deduped = engine
        .check_local_dedup(expected_hash, &dedup_dir)
        .unwrap()
        .expect("matching local file should dedup");
    assert_eq!(fs::read(&deduped).unwrap(), payload);

    // Tamper the original received file: verify must return ok=false AND dedup must refuse it!
    fs::write(&received_path, b"tampered-content-for-dedup-and-verify").unwrap();
    let bad_outcome = engine.verify_received_file(&received_path).unwrap();
    assert!(!bad_outcome.ok);
    assert_ne!(bad_outcome.expected_hash, bad_outcome.actual_hash);

    let dedup_after_tamper = engine.check_local_dedup(expected_hash, &dedup_dir).unwrap();
    assert!(dedup_after_tamper.is_none());

    // Unknown path not in history returns ok=false cleanly.
    let unknown_path = dir.path().join("untracked.bin");
    fs::write(&unknown_path, b"hello").unwrap();
    let unknown_outcome = engine.verify_received_file(&unknown_path).unwrap();
    assert!(!unknown_outcome.ok);
    assert_eq!(unknown_outcome.expected_hash, "");
}

#[tokio::test]
async fn panic_isolation_cleans_inflight_and_recovers_f11() {
    let controlled = ControlledDataPlane::new(FakeDataPlane::new());
    let sender = make_engine(0x61);
    sender.fs().insert_file("/src/f11.bin", vec![5u8; 512]);
    let send_res = sender
        .send(&[PathBuf::from("/src/f11.bin")], None, None, false)
        .await
        .unwrap();
    let ticket = send_res.ticket.unwrap();
    let decoded = Ticket::decode(&ticket, 10_000).unwrap();
    controlled.inner().register_share(
        decoded.root_hash,
        vec![ScannedFile {
            rel_path: PathBuf::from("f11.bin"),
            abs_path: PathBuf::from("/src/f11.bin"),
            size: 512,
            is_dir: false,
        }],
    );

    let receiver = Arc::new(ArcEngine::new(
        FakeTransport::new([0x62; 32]),
        controlled.clone(),
        FakeClock::new(10_010),
        FakeFs::new(100_000_000),
        RecordingEventSink::new(),
    ));

    controlled.set_panic_next();
    let entered = controlled.entered().notified();
    let r1 = Arc::clone(&receiver);
    let t1 = ticket.clone();
    let panicking =
        tokio::spawn(async move { r1.get_by_ticket(&t1, &PathBuf::from("/out")).await });

    entered.await;
    let r2 = Arc::clone(&receiver);
    let t2 = ticket.clone();
    let attached = tokio::spawn(async move { r2.get_by_ticket(&t2, &PathBuf::from("/out")).await });
    tokio::task::yield_now().await;

    controlled.release().notify_waiters();

    // Panicking task fails via JoinError, attached waiter gets a clean error instead of hanging,
    // and InFlightGuard removed the dead in_flight entry so a retry succeeds!
    assert!(panicking.await.unwrap_err().is_panic());
    let attached_err = attached.await.unwrap().unwrap_err();
    assert!(matches!(attached_err, CoreError::DataPlane(_)));

    let r3 = Arc::clone(&receiver);
    let t3 = ticket.clone();
    let entered2 = controlled.entered().notified();
    let retry = tokio::spawn(async move { r3.get_by_ticket(&t3, &PathBuf::from("/out")).await });
    entered2.await;
    controlled.release().notify_waiters();
    let ok = retry.await.unwrap().unwrap();
    assert_eq!(ok.bytes_received, 512);
}

fn hex_prefix_16(bytes: &[u8; 32]) -> String {
    arc_core::encode_hex(&bytes[..16])
}

#[tokio::test]
async fn engine_pause_resume_cancel_edges() {
    use arc_storage::ResumeRecord;

    let plain = make_engine(0x71);
    assert!(plain.store().is_none());
    assert!(matches!(
        plain.verify_received_file(std::path::Path::new("/tmp/x")),
        Err(CoreError::DataPlane(_))
    ));
    assert_eq!(plain.list_history(10).unwrap(), Vec::new());
    assert!(plain.transfer_snapshot("missing").is_none());
    assert!(matches!(
        plain.pause_transfer("missing"),
        Err(CoreError::TransferNotFound { .. })
    ));
    assert!(matches!(
        plain.resume_transfer("missing"),
        Err(CoreError::TransferNotFound { .. })
    ));
    assert!(matches!(
        plain.cancel_transfer("missing"),
        Err(CoreError::TransferNotFound { .. })
    ));

    let dir = TestDir::new("engine-edges");
    let store = Arc::new(ArcStore::open(dir.path().join("arc.redb")).unwrap());
    let engine = make_engine(0x72).with_store(Arc::clone(&store));
    assert!(engine.store().is_some());

    let persisted_id = "deadbeefcafebabe0000000000000001";
    store
        .upsert_resume(&ResumeRecord {
            transfer_id: persisted_id.to_owned(),
            root_hash: [0x22; 32],
            peer_id: "peer-72".to_owned(),
            file_name: "out.bin".to_owned(),
            total_bytes: 4096,
            chunk_size: 1024,
            chunk_count: 4,
            bitfield_bytes: vec![0x01],
            temp_path: dir.path().join("p.partial"),
            dest_path: dir.path().join("out.bin"),
            paused: false,
            created_at_unix: 9_000,
            updated_at_unix: 10_000,
            ticket: None,
            out_dir: None,
        })
        .unwrap();

    let paused = engine.pause_transfer(persisted_id).unwrap();
    assert_eq!(paused.state, "paused");
    assert!(engine.transfer_snapshot(persisted_id).is_some());

    let engine_restarted = make_engine(0x73).with_store(Arc::clone(&store));
    let resumed = engine_restarted.resume_transfer(persisted_id).unwrap();
    assert_eq!(resumed.state, "queued");
    assert!(engine_restarted.transfer_snapshot(persisted_id).is_none());
    assert!(
        !engine_restarted
            .persisted_resume_record(persisted_id)
            .unwrap()
            .unwrap()
            .paused
    );
    let _ = engine_restarted.cancel_transfer(persisted_id).unwrap();
    assert!(
        engine_restarted
            .persisted_resume_record(persisted_id)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        engine_restarted.pause_transfer(persisted_id),
        Err(CoreError::AlreadyCancelled { .. })
    ));
    assert!(matches!(
        engine_restarted.resume_transfer(persisted_id),
        Err(CoreError::AlreadyCancelled { .. })
    ));
}

#[tokio::test]
async fn verify_received_file_and_telemetry_error_edges() {
    use arc_core::RateEstimator;

    let mut est = RateEstimator::default();
    assert!(est.is_stalled());
    assert_eq!(est.eta_secs(0, 1024), None);
    let mut anchored = RateEstimator::with_start_ms(100);
    anchored.record(1024, 4096, 200);
    assert!(anchored.throughput_bps() > 0);
    assert_eq!(anchored.eta_secs(4096, 4096), Some(0));
    let snap = anchored.snapshot("t1", "transferring", 1024, 4096, 1);
    assert!((snap.progress_pct() - 25.0).abs() < f64::EPSILON);
    est = RateEstimator::with_alpha(f64::NAN);
    est.record(0, 0, 100);
    assert!((est.progress_pct() - 100.0).abs() < f64::EPSILON);
    assert!((est.snapshot("t0", "done", 0, 0, 0).progress_pct() - 100.0).abs() < f64::EPSILON);

    let dir = TestDir::new("verify-edges");
    let store = Arc::new(ArcStore::open(dir.path().join("arc.redb")).unwrap());
    let engine = make_engine(0x74).with_store(store);

    assert!(matches!(
        engine.verify_received_file(&dir.path().join("nope.bin")),
        Err(CoreError::Safety(
            arc_safety::SafetyError::PathNotFound { .. }
        ))
    ));
    let missing_dir_outcome = engine.verify_received_file(dir.path()).unwrap();
    assert!(!missing_dir_outcome.ok);
    assert_eq!(missing_dir_outcome.expected_hash, "");
    #[cfg(unix)]
    {
        let target = dir.path().join("real.txt");
        let sym = dir.path().join("sym.txt");
        fs::write(&target, b"hi").unwrap();
        std::os::unix::fs::symlink(&target, &sym).unwrap();
        assert!(matches!(
            engine.verify_received_file(&sym),
            Err(CoreError::Safety(
                arc_safety::SafetyError::SymlinkAtDestination { .. }
            ))
        ));
    }
}

#[tokio::test]
async fn interrupted_downloads_lists_only_running_ones_with_a_ticket() {
    use arc_storage::ResumeRecord;

    let dir = TestDir::new("interrupted-downloads");
    let store = Arc::new(ArcStore::open(dir.path().join("arc.redb")).unwrap());
    let engine = make_engine(0x73).with_store(Arc::clone(&store));
    let record = |id: &str, paused: bool, ticket: Option<&str>| ResumeRecord {
        transfer_id: id.to_owned(),
        root_hash: [0x33; 32],
        peer_id: "peer-73".to_owned(),
        file_name: "out.bin".to_owned(),
        total_bytes: 4096,
        chunk_size: 0,
        chunk_count: 0,
        bitfield_bytes: Vec::new(),
        temp_path: dir.path().join("p.partial"),
        dest_path: dir.path().join("out.bin"),
        paused,
        created_at_unix: 1,
        updated_at_unix: 1,
        ticket: ticket.map(str::to_owned),
        out_dir: ticket.map(|_| dir.path().to_path_buf()),
    };
    for rec in [
        record("running", false, Some("arc1_running")),
        record("paused", true, Some("arc1_paused")),
        record("no-ticket", false, None),
    ] {
        store.upsert_resume(&rec).unwrap();
    }

    let found = engine.interrupted_downloads();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].transfer_id, "running");
    assert_eq!(found[0].ticket, "arc1_running");
    assert_eq!(found[0].out_dir, dir.path());
}

#[tokio::test]
async fn mid_transfer_offer_expiry_must_not_abort_accepted_download() {
    let fake_dp = FakeDataPlane::new();
    let root_hash = [0x44u8; 32];
    fake_dp.register_share(
        root_hash,
        vec![ScannedFile {
            rel_path: PathBuf::from("movie.mkv"),
            abs_path: PathBuf::from("/src/movie.mkv"),
            size: 2048,
            is_dir: false,
        }],
    );
    let controlled = ControlledDataPlane::new(fake_dp);
    let receiver = Arc::new(ArcEngine::new(
        FakeTransport::new([0x81; 32]),
        controlled.clone(),
        FakeClock::new(10_000),
        FakeFs::new(100_000_000),
        RecordingEventSink::new(),
    ));

    let offer_id = [0x88u8; 16];
    let summary = OfferSummary {
        offer_id,
        root_hash,
        file_count: 1,
        total_bytes: 2048,
        top_names: vec!["movie.mkv".to_owned()],
        note: None,
        expires_at_unix: 10_060,
    };
    receiver.receive_offer([0x80; 32], summary).unwrap();

    let entered = controlled.entered().notified();
    let r = Arc::clone(&receiver);
    let handle = tokio::spawn(async move {
        r.accept_offer(offer_id, None, Path::new("/downloads"))
            .await
    });
    entered.await;

    // Advance well past offer TTL while transfer is in flight and sweep expired offers.
    receiver.clock().set(20_000);
    assert!(
        receiver.sweep_expired().is_empty(),
        "in-flight accepted/transferring offer must not expire"
    );

    controlled.release().notify_waiters();
    let outcome = handle.await.unwrap().unwrap();
    assert_eq!(outcome.bytes_received, 2048);
    assert_eq!(receiver.offer_state(&offer_id), Some(OfferState::Complete));
}

#[tokio::test]
async fn concurrent_accept_offer_race_attaches_atomically() {
    let fake_dp = FakeDataPlane::new();
    let root_hash = [0x55u8; 32];
    fake_dp.register_share(
        root_hash,
        vec![ScannedFile {
            rel_path: PathBuf::from("data.bin"),
            abs_path: PathBuf::from("/src/data.bin"),
            size: 1024,
            is_dir: false,
        }],
    );
    let controlled = ControlledDataPlane::new(fake_dp);
    let receiver = Arc::new(ArcEngine::new(
        FakeTransport::new([0x91; 32]),
        controlled.clone(),
        FakeClock::new(10_000),
        FakeFs::new(100_000_000),
        RecordingEventSink::new(),
    ));

    let offer_id = [0x99u8; 16];
    receiver
        .receive_offer(
            [0x90; 32],
            OfferSummary {
                offer_id,
                root_hash,
                file_count: 1,
                total_bytes: 1024,
                top_names: vec!["data.bin".to_owned()],
                note: None,
                expires_at_unix: 99_999,
            },
        )
        .unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let entered = controlled.entered().notified();

    let r1 = Arc::clone(&receiver);
    let b1 = Arc::clone(&barrier);
    let h1 = tokio::spawn(async move {
        b1.wait().await;
        r1.accept_offer(offer_id, None, Path::new("/out")).await
    });

    let r2 = Arc::clone(&receiver);
    let b2 = Arc::clone(&barrier);
    let h2 = tokio::spawn(async move {
        b2.wait().await;
        r2.accept_offer(offer_id, None, Path::new("/out")).await
    });

    entered.await;
    tokio::task::yield_now().await;
    controlled.release().notify_waiters();

    let o1 = h1.await.unwrap().unwrap();
    let o2 = h2.await.unwrap().unwrap();
    assert_eq!(o1, o2);
    assert_eq!(controlled.fetch_count(), 1);
}

#[tokio::test]
async fn pause_during_verifying_is_rejected() {
    use std::sync::{Mutex, OnceLock, Weak};

    type TestEngine =
        ArcEngine<FakeTransport, FakeDataPlane, FakeClock, FakeFs, VerifyingPauseSink>;

    #[derive(Debug, Default, Clone)]
    struct VerifyingPauseSink {
        engine: Arc<OnceLock<Weak<TestEngine>>>,
        pause_result: Arc<Mutex<Option<Result<String, String>>>>,
    }

    impl EventSink for VerifyingPauseSink {
        fn emit(&self, event: CoreEvent) {
            if let CoreEvent::TransferProgress {
                transfer_id,
                state: "verifying",
                ..
            } = event
                && let Some(eng) = self.engine.get().and_then(Weak::upgrade)
            {
                let res = eng
                    .pause_transfer(&transfer_id)
                    .map(|s| s.state)
                    .map_err(|e| e.to_string());
                *self.pause_result.lock().unwrap() = Some(res);
            }
        }
    }

    let sender = make_engine(0xC1);
    sender.fs().insert_file("/src/v.bin", vec![3u8; 512]);
    let ticket = sender
        .send(&[PathBuf::from("/src/v.bin")], None, None, false)
        .await
        .unwrap()
        .ticket
        .unwrap();

    let sink = VerifyingPauseSink::default();
    let receiver = Arc::new(ArcEngine::new(
        FakeTransport::new([0xC2; 32]),
        sender.data_plane().clone(),
        FakeClock::new(10_010),
        FakeFs::new(100_000_000),
        sink.clone(),
    ));
    sink.engine.set(Arc::downgrade(&receiver)).unwrap();

    let outcome = receiver
        .get_by_ticket(&ticket, Path::new("/out"))
        .await
        .unwrap();
    assert_eq!(outcome.bytes_received, 512);

    let pause_res = sink
        .pause_result
        .lock()
        .unwrap()
        .take()
        .expect("verifying progress event must have fired");
    assert!(
        pause_res.is_err(),
        "pause_transfer during Verifying must be rejected, got {pause_res:?}"
    );
    assert!(pause_res.unwrap_err().contains("verifying"));
}

#[tokio::test]
async fn report_upload_tracks_tickets_and_peer_offers() {
    // 1. Multi-file ticket upload: root_only finishes without completing; full upload completes & re-queues.
    let sender = make_engine(0xD1);
    sender.fs().insert_file("/bundle/a.bin", vec![1u8; 100]);
    sender.fs().insert_file("/bundle/b.bin", vec![2u8; 200]);
    let ticket_send = sender
        .send(&[PathBuf::from("/bundle")], None, None, false)
        .await
        .unwrap();
    let ticket = Ticket::decode(ticket_send.ticket.as_deref().unwrap(), 10_000).unwrap();

    // Root-only fetch of a 2-file share emits progress, not TransferComplete.
    let matched = sender.report_upload(&UploadReport {
        peer: None,
        root_hash: ticket.root_hash,
        bytes: 50,
        finished: true,
        root_only: true,
    });
    assert_eq!(matched.as_deref(), Some(ticket_send.transfer_id.as_str()));
    assert!(
        !sender
            .events()
            .events()
            .iter()
            .any(|ev| matches!(ev, CoreEvent::TransferComplete { .. }))
    );

    // Full upload finishes ticket transfer and resets state to "queued" for future peers.
    let matched2 = sender.report_upload(&UploadReport {
        peer: None,
        root_hash: ticket.root_hash,
        bytes: 300,
        finished: true,
        root_only: false,
    });
    assert_eq!(matched2.as_deref(), Some(ticket_send.transfer_id.as_str()));
    assert_eq!(
        sender
            .transfer_snapshot(&ticket_send.transfer_id)
            .unwrap()
            .state,
        "queued"
    );
    assert!(sender.events().events().iter().any(|ev| matches!(
        ev,
        CoreEvent::TransferComplete {
            files_received: 2,
            bytes_received: 300,
            ..
        }
    )));

    // 2. Peer offer upload matches the outbound offer and emits "sending" progress.
    let peer = [0xD2; 32];
    let offer_send = sender
        .send(&[PathBuf::from("/bundle")], Some(peer), None, false)
        .await
        .unwrap();
    let offer_match = sender.report_upload(&UploadReport {
        peer: Some(peer),
        root_hash: ticket.root_hash,
        bytes: 150,
        finished: false,
        root_only: false,
    });
    assert_eq!(
        offer_match.as_deref(),
        Some(offer_send.transfer_id.as_str())
    );
    assert!(sender.events().events().iter().any(|ev| matches!(
        ev,
        CoreEvent::TransferProgress {
            transfer_id,
            state: "sending",
            bytes_transferred: 150,
            total_bytes: 300,
        } if transfer_id == &offer_send.transfer_id
    )));
}

#[tokio::test]
async fn verify_folder_persisted_resume_control_and_offer_wire_edges() {
    let dir = TestDir::new("folder-verify-ctrl");
    let store = Arc::new(ArcStore::open(dir.path.join("arc.redb")).unwrap());
    let folder = dir.path.join("bundle");
    fs::create_dir_all(folder.join("sub")).unwrap();
    let f1 = folder.join("a.txt");
    let f2 = folder.join("sub/b.txt");
    fs::write(&f1, b"alpha").unwrap();
    fs::write(&f2, b"bravo").unwrap();
    let h1 = *blake3::hash(b"alpha").as_bytes();
    let h2 = *blake3::hash(b"bravo").as_bytes();

    store
        .append_history(
            &HistoryRecord {
                transfer_id: "folder-tx".to_owned(),
                peer_id: "peer-1".to_owned(),
                file_name: "bundle".to_owned(),
                dest_path: folder.clone(),
                total_bytes: 10,
                root_hash: h1,
                status: HistoryStatus::Completed,
                completed_at_unix: 1_700_000_050,
                error_reason: None,
                files: vec![
                    arc_storage::HistoryFile {
                        path: f1.clone(),
                        size: 5,
                        blake3: h1,
                    },
                    arc_storage::HistoryFile {
                        path: f2.clone(),
                        size: 5,
                        blake3: h2,
                    },
                ],
            },
            1_700_000_050,
        )
        .unwrap();

    // Seed a paused persisted-only resume record (post-restart state).
    store
        .upsert_resume(&arc_storage::ResumeRecord {
            transfer_id: "persisted-paused".to_owned(),
            root_hash: h1,
            peer_id: "peer-1".to_owned(),
            file_name: "a.txt".to_owned(),
            total_bytes: 5,
            chunk_size: 0,
            chunk_count: 0,
            bitfield_bytes: Vec::new(),
            temp_path: dir.path.join(".arc-tmp/partial"),
            dest_path: f1.clone(),
            paused: true,
            created_at_unix: 1_700_000_000,
            updated_at_unix: 1_700_000_000,
            ticket: Some("arc1_dummy".to_owned()),
            out_dir: Some(dir.path.clone()),
        })
        .unwrap();

    let engine = ArcEngine::new(
        FakeTransport::new([0xE1; 32]),
        FakeDataPlane::default(),
        FakeClock::new(1_700_000_100),
        RealFs,
        RecordingEventSink::default(),
    )
    .with_store(Arc::clone(&store));

    // Intact folder verification succeeds.
    let ok = engine.verify_received_file(&folder).unwrap();
    assert!(ok.ok);

    // Tampered child file fails folder verification cleanly.
    fs::write(&f2, b"BRAVO").unwrap();
    let bad = engine.verify_received_file(&folder).unwrap();
    assert!(!bad.ok);

    // Unknown directory returns Ok(VerifyOutcome { ok: false, .. }).
    let empty_dir = dir.path.join("untracked");
    fs::create_dir_all(&empty_dir).unwrap();
    let missing = engine.verify_received_file(&empty_dir).unwrap();
    assert!(!missing.ok);

    // Persisted-only post-restart resume & cancel.
    assert!(
        engine
            .persisted_resume_record("persisted-paused")
            .unwrap()
            .is_some()
    );
    let resumed = engine.resume_transfer("persisted-paused").unwrap();
    assert_eq!(resumed.state, "queued");
    assert!(
        !store
            .get_resume("persisted-paused")
            .unwrap()
            .unwrap()
            .paused
    );
    let cancelled = engine.cancel("persisted-paused").await.unwrap();
    assert_eq!(cancelled.state, "cancelled");
    assert!(store.get_resume("persisted-paused").unwrap().is_none());
}

#[tokio::test]
async fn accept_offer_preflight_insufficient_space_rolls_back() {
    let h1 = *blake3::hash(b"alpha").as_bytes();
    // Preflight InsufficientSpace on accept_offer must roll back Accepted -> Failed.
    let fs_low = FakeFs::default();
    fs_low.set_available_space(10);
    let low_engine = ArcEngine::new(
        FakeTransport::new([0xE2; 32]),
        FakeDataPlane::default(),
        FakeClock::new(1_700_000_100),
        fs_low,
        RecordingEventSink::default(),
    );
    let offer_id = [0x99; 16];
    let peer = [0xE3; 32];
    low_engine
        .receive_offer(
            peer,
            OfferSummary {
                offer_id,
                root_hash: h1,
                file_count: 1,
                total_bytes: 5000,
                top_names: vec!["big.bin".to_owned()],
                note: None,
                expires_at_unix: 1_700_000_500,
            },
        )
        .unwrap();
    let err = low_engine
        .accept_offer(offer_id, None, Path::new("/out"))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::InsufficientSpace { .. }));
    assert!(matches!(
        low_engine.get_offer(&offer_id).unwrap().state,
        OfferState::Failed { .. }
    ));
}
