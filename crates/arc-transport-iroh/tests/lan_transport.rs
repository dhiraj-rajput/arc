#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use std::fs;
use std::time::Duration;

use arc_core::fakes::RecordingEventSink;
use arc_core::{ArcEngine, ProbeStatus, RealFs, SystemClock, Transport};
use arc_transport_iroh::{IrohConfig, IrohTransport, MdnsMode};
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
async fn e01_lan_only_ticket_transfer_doctor_and_clean_shutdown() {
    let tmp = TempDir::new().unwrap();
    let sender_data = tmp.path().join("sender-data");
    let recv_data = tmp.path().join("recv-data");
    let src_dir = tmp.path().join("src");
    let recv_dir = tmp.path().join("out");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&recv_dir).unwrap();

    let payload = deterministic_bytes(256 * 1024 + 137, 42);
    let expected_hash = *blake3::hash(&payload).as_bytes();
    let src_file = src_dir.join("random-payload.bin");
    fs::write(&src_file, &payload).unwrap();

    let mut sender_cfg = IrohConfig::lan_only(&sender_data);
    sender_cfg.loopback_only = true;
    sender_cfg.mdns = MdnsMode::ListenOnly;

    let mut recv_cfg = IrohConfig::lan_only(&recv_data);
    recv_cfg.loopback_only = true;
    recv_cfg.mdns = MdnsMode::ListenOnly;

    let sender_transport = IrohTransport::bind(sender_cfg).await.unwrap();
    let recv_transport = IrohTransport::bind(recv_cfg).await.unwrap();

    recv_transport.add_peer_addr(sender_transport.endpoint_addr());

    let checks = Transport::doctor_probe(&sender_transport).await.unwrap();
    assert!(
        checks
            .iter()
            .any(|c| c.name == "endpoint" && c.status == ProbeStatus::Ok)
    );
    assert!(
        checks
            .iter()
            .any(|c| c.name == "interfaces" && c.status == ProbeStatus::Ok)
    );
    assert!(checks.iter().any(|c| c.name == "mdns"));
    assert!(
        checks
            .iter()
            .any(|c| c.name == "relay" && c.status == ProbeStatus::Ok)
    );

    let sender_engine = ArcEngine::new(
        sender_transport.clone(),
        sender_transport.clone(),
        SystemClock,
        RealFs,
        RecordingEventSink::new(),
    );
    let recv_engine = ArcEngine::new(
        recv_transport.clone(),
        recv_transport.clone(),
        SystemClock,
        RealFs,
        RecordingEventSink::new(),
    );

    let send_out = sender_engine
        .send(&[src_file], None, None, true)
        .await
        .unwrap();
    let ticket = send_out.ticket.expect("ticket must be returned");

    let get_out = recv_engine.get_by_ticket(&ticket, &recv_dir).await.unwrap();
    assert_eq!(get_out.files_received, 1);
    assert_eq!(
        get_out.bytes_received,
        u64::try_from(payload.len()).unwrap()
    );

    let received_path = recv_dir.join("random-payload.bin");
    let actual_bytes = fs::read(&received_path).unwrap();
    assert_eq!(*blake3::hash(&actual_bytes).as_bytes(), expected_hash);

    // Shutdown is idempotent and does not double-shutdown `sender_store`.
    recv_transport.shutdown().await.unwrap();
    recv_transport.shutdown().await.unwrap();
    sender_transport.shutdown().await.unwrap();
    sender_transport.shutdown().await.unwrap();
}

#[tokio::test]
async fn e01_control_wire_offer_and_accept_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let sender_data = tmp.path().join("sender-data");
    let recv_data = tmp.path().join("recv-data");
    let src_dir = tmp.path().join("src");
    let recv_dir = tmp.path().join("out");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&recv_dir).unwrap();

    let payload = deterministic_bytes(64 * 1024, 99);
    let expected_hash = *blake3::hash(&payload).as_bytes();
    let src_file = src_dir.join("offer.bin");
    fs::write(&src_file, &payload).unwrap();

    let mut sender_cfg = IrohConfig::lan_only(&sender_data);
    sender_cfg.loopback_only = true;
    sender_cfg.mdns = MdnsMode::Off;

    let mut recv_cfg = IrohConfig::lan_only(&recv_data);
    recv_cfg.loopback_only = true;
    recv_cfg.mdns = MdnsMode::Off;

    let sender_transport = IrohTransport::bind(sender_cfg).await.unwrap();
    let recv_transport = IrohTransport::bind(recv_cfg).await.unwrap();

    sender_transport.add_peer_addr(recv_transport.endpoint_addr());
    recv_transport.add_peer_addr(sender_transport.endpoint_addr());

    let mut sender_rx = sender_transport.take_wire_receiver().unwrap();
    let mut recv_rx = recv_transport.take_wire_receiver().unwrap();

    let sender_engine = std::sync::Arc::new(ArcEngine::new(
        sender_transport.clone(),
        sender_transport.clone(),
        SystemClock,
        RealFs,
        RecordingEventSink::new(),
    ));
    let recv_engine = std::sync::Arc::new(ArcEngine::new(
        recv_transport.clone(),
        recv_transport.clone(),
        SystemClock,
        RealFs,
        RecordingEventSink::new(),
    ));

    let s_eng = std::sync::Arc::clone(&sender_engine);
    let s_pump = tokio::spawn(async move {
        while let Some((from, msg)) = sender_rx.recv().await {
            let _ = s_eng.handle_wire_message(from, msg);
        }
    });
    let r_eng = std::sync::Arc::clone(&recv_engine);
    let r_pump = tokio::spawn(async move {
        while let Some((from, msg)) = recv_rx.recv().await {
            let _ = r_eng.handle_wire_message(from, msg);
        }
    });

    let send_res = sender_engine
        .send(
            &[src_file],
            Some(recv_engine.endpoint_id()),
            Some("hello\x1b[31m"),
            true,
        )
        .await
        .unwrap();
    assert!(send_res.ticket.is_none());

    let offer = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let offers = recv_engine.pending_offers();
            if let Some(first) = offers.into_iter().next() {
                return first;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let accepted = recv_engine
        .accept_offer(offer.summary.offer_id, None, &recv_dir)
        .await
        .unwrap();
    assert_eq!(accepted.files_received, 1);

    let got_bytes = fs::read(recv_dir.join("offer.bin")).unwrap();
    assert_eq!(*blake3::hash(&got_bytes).as_bytes(), expected_hash);

    sender_transport.shutdown().await.unwrap();
    recv_transport.shutdown().await.unwrap();
    s_pump.abort();
    r_pump.abort();
}

#[tokio::test]
async fn e20_ansi_bidi_filename_sanitized_on_receive() {
    let tmp = TempDir::new().unwrap();
    let sender_data = tmp.path().join("sender-data");
    let recv_data = tmp.path().join("recv-data");
    let src_dir = tmp.path().join("src");
    let recv_dir = tmp.path().join("out");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&recv_dir).unwrap();

    // Windows NTFS forbids ASCII control bytes like 0x1B in on-disk filenames, so exercise
    // the Unicode RLO bidi attack on Windows and both ANSI+bidi on Unix.
    #[cfg(windows)]
    let malicious_name = "invoice_\u{202E}gpj.exe";
    #[cfg(not(windows))]
    let malicious_name = "invoice_\x1b[31m\u{202E}gpj.exe";
    let payload = deterministic_bytes(16 * 1024, 7);
    let expected_hash = *blake3::hash(&payload).as_bytes();
    let src_file = src_dir.join(malicious_name);
    fs::write(&src_file, &payload).unwrap();

    let mut sender_cfg = IrohConfig::lan_only(&sender_data);
    sender_cfg.loopback_only = true;
    sender_cfg.mdns = MdnsMode::Off;

    let mut recv_cfg = IrohConfig::lan_only(&recv_data);
    recv_cfg.loopback_only = true;
    recv_cfg.mdns = MdnsMode::Off;

    let sender_transport = IrohTransport::bind(sender_cfg).await.unwrap();
    let recv_transport = IrohTransport::bind(recv_cfg).await.unwrap();
    recv_transport.add_peer_addr(sender_transport.endpoint_addr());

    let sender_engine = ArcEngine::new(
        sender_transport.clone(),
        sender_transport.clone(),
        SystemClock,
        RealFs,
        RecordingEventSink::new(),
    );
    let recv_engine = ArcEngine::new(
        recv_transport.clone(),
        recv_transport.clone(),
        SystemClock,
        RealFs,
        RecordingEventSink::new(),
    );

    let ticket = sender_engine
        .send(&[src_file], None, None, true)
        .await
        .unwrap()
        .ticket
        .unwrap();

    let got = recv_engine.get_by_ticket(&ticket, &recv_dir).await.unwrap();
    assert_eq!(got.files_received, 1);

    let entries: Vec<_> = fs::read_dir(&recv_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name() != ".arc-tmp")
        .collect();
    assert_eq!(entries.len(), 1);
    let saved_name = entries[0].file_name().to_string_lossy().into_owned();
    assert!(!saved_name.contains('\x1b'));
    assert!(!saved_name.contains('\u{202E}'));
    assert!(saved_name.contains("[U+202E]"));
    assert_eq!(saved_name, "invoice_[U+202E]gpj.exe");

    let saved_bytes = fs::read(entries[0].path()).unwrap();
    assert_eq!(*blake3::hash(&saved_bytes).as_bytes(), expected_hash);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(entries[0].path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode & 0o111, 0);
        assert_eq!(mode, 0o600);
    }

    recv_transport.shutdown().await.unwrap();
    sender_transport.shutdown().await.unwrap();
}
