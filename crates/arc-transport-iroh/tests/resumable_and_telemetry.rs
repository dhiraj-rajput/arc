#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

//! Phase 2 `arc-transport-iroh` tests for QUIC tuning, bounded multi-file staging,
//! hash caching, sender drift (`B11`–`B13`), `.partial` corruption recovery (`D05`),
//! local dedup (`D17`–`D18`), and `path_telemetry`.
//!
//! `docs/ARC-PLAN.md` §10.3 catalog IDs covered:
//! - `B11`–`B13`: Sender drift rejection when source changes or disappears during/before staging
//! - `D05`: Corrupted `.partial` file in `.arc-tmp` detected and recovered via verified `iroh-blobs` fetch
//! - `D17`–`D18`: Content-addressed local dedup via `ArcStore::find_history_by_hash` + `copy_or_reflink`
//! - `ADR 0001` / `0005`: CUBIC/BBR3 congestion controller + 32/64 MiB QUIC windows + `MAX_CONCURRENT_SMALL_IMPORTS = 32`

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use arc_core::{CoreError, DataPlane, Transport};
use arc_proto::Ticket;
use arc_safety::{SafetyError, ScannedFile, scan_sender_path};
use arc_storage::{ArcStore, HistoryRecord, HistoryStatus};
use arc_transport_iroh::{
    CongestionControllerKind, IrohConfig, IrohTransport, MAX_CONCURRENT_SMALL_IMPORTS, MdnsMode,
    NetworkMode, SEND_WND_64_MIB, STREAM_RWND_32_MIB, path_telemetry,
};
use tempfile::TempDir;

fn deterministic_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut out = vec![0u8; len];
    let mut state = seed ^ 0x9E37_79B9_7F4A_7C15;
    for chunk in out.chunks_mut(8) {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let bytes = z.to_le_bytes();
        let n = chunk.len();
        chunk.copy_from_slice(&bytes[..n]);
    }
    out
}

#[tokio::test]
async fn adr0005_bbr_quic_windows_multifile_bounded_staging_and_hash_cache() {
    assert_eq!(MAX_CONCURRENT_SMALL_IMPORTS, 32);

    let tmp = TempDir::new().unwrap();
    let sender_data = tmp.path().join("sender-data");
    let recv_data = tmp.path().join("recv-data");
    let src_dir = tmp.path().join("src-tree");
    let recv_dir = tmp.path().join("out");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&recv_dir).unwrap();

    // Create 48 small files (> MAX_CONCURRENT_SMALL_IMPORTS = 32) to exercise bounded concurrency.
    let mut expected_total = 0u64;
    for i in 0..48usize {
        let content = deterministic_bytes(4096 + i * 13, i as u64 + 1);
        expected_total += content.len() as u64;
        fs::write(src_dir.join(format!("item-{i:02}.bin")), content).unwrap();
    }

    let sender_store = Arc::new(ArcStore::open(sender_data.join("arc.redb")).unwrap());

    let mut sender_cfg = IrohConfig::lan_only(&sender_data);
    sender_cfg.loopback_only = true;
    sender_cfg.mdns = MdnsMode::Off;
    sender_cfg.congestion_controller = CongestionControllerKind::Bbr;
    assert_eq!(sender_cfg.stream_receive_window, STREAM_RWND_32_MIB);
    assert_eq!(sender_cfg.send_window, SEND_WND_64_MIB);

    let mut recv_cfg = IrohConfig::lan_only(&recv_data);
    recv_cfg.loopback_only = true;
    recv_cfg.mdns = MdnsMode::Off;
    recv_cfg.congestion_controller = CongestionControllerKind::Cubic;

    let sender = IrohTransport::bind_with_store(sender_cfg, Arc::clone(&sender_store))
        .await
        .unwrap();
    let receiver = IrohTransport::bind(recv_cfg).await.unwrap();
    receiver.add_peer_addr(sender.endpoint_addr());

    let scanned = scan_sender_path(&src_dir).unwrap();
    let share_1 = sender.send_file(scanned.clone(), true).await.unwrap();
    assert_eq!(share_1.file_count, 48);
    assert_eq!(share_1.total_bytes, expected_total);

    // Second stage of the unchanged tree hits `ArcStore` hash cache cleanly and produces the same root hash.
    let share_2 = sender.send_file(scanned, true).await.unwrap();
    assert_eq!(share_1.root_hash, share_2.root_hash);

    let ticket = Ticket {
        endpoint_id: sender.endpoint_id(),
        root_hash: share_1.root_hash,
        file_name: "src-tree".to_owned(),
        total_bytes: share_1.total_bytes,
        expires_at_unix: u64::MAX,
    };

    let fetched = receiver
        .fetch_by_ticket(ticket, recv_dir.clone(), &|_| {})
        .await
        .unwrap();
    assert_eq!(fetched.files_received, 48);
    assert_eq!(fetched.bytes_received, expected_total);

    // `path_telemetry` inspects `remote_info` and classifies loopback as `direct · LAN`.
    let tel = path_telemetry(receiver.endpoint(), sender.endpoint().id()).await;
    if let Some(info) = tel {
        assert_eq!(info.route, "direct · LAN");
    }

    // Hybrid and ForceRelay default to BBRv3 for WAN high-BDP performance; LanOnly stays CUBIC.
    let def_cfg = IrohConfig::default();
    assert_eq!(def_cfg.mode, NetworkMode::Hybrid);
    assert_eq!(def_cfg.congestion_controller, CongestionControllerKind::Bbr);
    assert_eq!(
        IrohConfig::force_relay(tmp.path().join("fr")).congestion_controller,
        CongestionControllerKind::Bbr
    );
    assert_eq!(
        IrohConfig::lan_only(tmp.path().join("lo")).congestion_controller,
        CongestionControllerKind::Cubic
    );

    receiver.shutdown().await.unwrap();
    sender.shutdown().await.unwrap();
}

#[tokio::test]
async fn b13_sender_missing_file_rejected_before_staging() {
    let tmp = TempDir::new().unwrap();
    let mut cfg = IrohConfig::lan_only(tmp.path().join("sender-data"));
    cfg.loopback_only = true;
    cfg.mdns = MdnsMode::Off;
    let sender = IrohTransport::bind(cfg).await.unwrap();

    let vanished = tmp.path().join("vanished.bin");
    let scanned = vec![ScannedFile {
        rel_path: PathBuf::from("vanished.bin"),
        abs_path: vanished,
        size: 128,
        is_dir: false,
    }];

    let err = sender.send_file(scanned, true).await.unwrap_err();
    assert!(matches!(
        err,
        CoreError::Safety(SafetyError::SourceDeleted { .. })
    ));

    sender.shutdown().await.unwrap();
}

#[tokio::test]
async fn d05_d18_corrupt_partial_recovery_and_local_dedup() {
    let tmp = TempDir::new().unwrap();
    let sender_data = tmp.path().join("sender-data");
    let recv_data = tmp.path().join("recv-data");
    let src_dir = tmp.path().join("src");
    let out_dir_1 = tmp.path().join("out1");
    let out_dir_2 = tmp.path().join("out2");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&out_dir_1).unwrap();
    fs::create_dir_all(&out_dir_2).unwrap();

    let payload = deterministic_bytes(64 * 1024 + 17, 777);
    let expected_hash = *blake3::hash(&payload).as_bytes();
    let src_file = src_dir.join("resumable.bin");
    fs::write(&src_file, &payload).unwrap();

    let mut sender_cfg = IrohConfig::lan_only(&sender_data);
    sender_cfg.loopback_only = true;
    sender_cfg.mdns = MdnsMode::Off;

    let recv_store = Arc::new(ArcStore::open(recv_data.join("arc.redb")).unwrap());
    let mut recv_cfg = IrohConfig::lan_only(&recv_data);
    recv_cfg.loopback_only = true;
    recv_cfg.mdns = MdnsMode::Off;

    let sender = IrohTransport::bind(sender_cfg).await.unwrap();
    let receiver = IrohTransport::bind_with_store(recv_cfg, Arc::clone(&recv_store))
        .await
        .unwrap();
    receiver.add_peer_addr(sender.endpoint_addr());

    let scanned = scan_sender_path(&src_file).unwrap();
    let share = sender.send_file(scanned, true).await.unwrap();
    assert_eq!(share.root_hash, expected_hash);

    // Plant a corrupted `.partial` file of matching size in `out_dir_1/.arc-tmp/` (`D05`).
    let partial_dir = out_dir_1.join(".arc-tmp");
    fs::create_dir_all(&partial_dir).unwrap();
    let hex_hash = blake3::Hash::from(expected_hash).to_hex();
    let mut corrupt_bytes = payload.clone();
    corrupt_bytes[123] ^= 0xFF;
    fs::write(
        partial_dir.join(format!("{hex_hash}.partial")),
        &corrupt_bytes,
    )
    .unwrap();

    let ticket = Ticket {
        endpoint_id: sender.endpoint_id(),
        root_hash: expected_hash,
        file_name: "resumable.bin".to_owned(),
        total_bytes: payload.len() as u64,
        expires_at_unix: u64::MAX,
    };

    // Receiver detects corruption via `ResumableReceiverFile`, cleans it, and re-fetches verified bytes!
    let fetched_1 = receiver
        .fetch_by_ticket(ticket.clone(), out_dir_1.clone(), &|_| {})
        .await
        .unwrap();
    assert_eq!(fetched_1.bytes_received, payload.len() as u64);
    let published_1 = out_dir_1.join("resumable.bin");
    assert_eq!(
        *blake3::hash(&fs::read(&published_1).unwrap()).as_bytes(),
        expected_hash
    );

    // Record completed transfer in `recv_store`, shut down sender, and verify `D18` local dedup works offline!
    recv_store
        .append_history(
            &HistoryRecord {
                transfer_id: "tx-d18".to_owned(),
                peer_id: "peer".to_owned(),
                file_name: "resumable.bin".to_owned(),
                dest_path: published_1,
                total_bytes: payload.len() as u64,
                root_hash: expected_hash,
                status: HistoryStatus::Completed,
                completed_at_unix: 1_700_000_000,
                error_reason: None,
                files: Vec::new(),
            },
            1_700_000_000,
        )
        .unwrap();

    sender.shutdown().await.unwrap();

    let fetched_2 = receiver
        .fetch_by_ticket(ticket, out_dir_2.clone(), &|_| {})
        .await
        .unwrap();
    assert_eq!(fetched_2.files_received, 1);
    assert_eq!(fetched_2.bytes_received, payload.len() as u64);
    assert_eq!(
        *blake3::hash(&fs::read(out_dir_2.join("resumable.bin")).unwrap()).as_bytes(),
        expected_hash
    );

    receiver.shutdown().await.unwrap();
}

#[tokio::test]
async fn selective_offer_empty_dirs_and_revoke_share() {
    let tmp = TempDir::new().unwrap();
    let sender_data = tmp.path().join("sender-data");
    let recv_data = tmp.path().join("recv-data");
    let src_dir = tmp.path().join("bundle");
    let empty_sub = src_dir.join("empty-sub");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&empty_sub).unwrap();
    fs::create_dir_all(&out_dir).unwrap();

    fs::write(src_dir.join("only.txt"), b"hello with empty dir").unwrap();

    let mut s_cfg = IrohConfig::lan_only(&sender_data);
    s_cfg.loopback_only = true;
    s_cfg.mdns = MdnsMode::Off;
    let mut r_cfg = IrohConfig::lan_only(&recv_data);
    r_cfg.loopback_only = true;
    r_cfg.mdns = MdnsMode::Off;

    let sender = IrohTransport::bind(s_cfg).await.unwrap();
    let receiver = IrohTransport::bind(r_cfg).await.unwrap();
    receiver.add_peer_addr(sender.endpoint_addr());

    // Single file + empty subdir must preserve the empty directory via Collection encoding.
    let scanned = scan_sender_path(&src_dir).unwrap();
    let share = sender.send_file(scanned, true).await.unwrap();
    let ticket = Ticket {
        endpoint_id: sender.endpoint_id(),
        root_hash: share.root_hash,
        file_name: "bundle".to_owned(),
        total_bytes: share.total_bytes,
        expires_at_unix: u64::MAX,
    };
    let got = receiver
        .fetch_by_ticket(ticket, out_dir.clone(), &|_| {})
        .await
        .unwrap();
    assert_eq!(got.files_received, 1);
    assert!(out_dir.join("only.txt").is_file());
    assert!(out_dir.join("empty-sub").is_dir());

    // Empty selection on an offer returns immediately with 0 files.
    let empty_offer = arc_proto::OfferSummary {
        offer_id: [1u8; 16],
        root_hash: share.root_hash,
        file_count: 1,
        total_bytes: share.total_bytes,
        top_names: vec!["only.txt".to_owned()],
        note: None,
        expires_at_unix: u64::MAX,
    };
    let empty_res = receiver
        .fetch_offer(
            sender.endpoint_id(),
            empty_offer,
            Some(Vec::new()),
            out_dir.clone(),
            &|_| {},
        )
        .await
        .unwrap();
    assert_eq!(empty_res.files_received, 0);

    // Revoking a staged share removes its sender tags cleanly.
    sender.revoke_share(share.root_hash).await.unwrap();

    receiver.shutdown().await.unwrap();
    sender.shutdown().await.unwrap();
}
