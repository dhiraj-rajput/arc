#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

mod common;

use std::collections::HashMap;
use std::fs;
use std::process::Command;

use arc_ipc::{
    DoctorResult, GetParams, GetResult, Handshake, HandshakeParams, IPC_PROTOCOL_VERSION,
    MAX_IPC_LINE_BYTES, RPC_VERSION_MISMATCH, SendParams, SendResult, SendState, ShutdownResult,
    StatusResult, read_bounded_line, write_json_line,
};
use arc_transport_iroh::{MdnsMode, NetworkMode};
use arcd::env::resolve_data_dir_with;
use arcd::{DaemonConfig, start_daemon};
use common::{
    RpcWriter, connect_ipc, deterministic_bytes, ipc_endpoint_path, rpc_ok, start_lan_daemon,
};
use tempfile::TempDir;
use tokio::io::{AsyncBufRead, AsyncWriteExt};

async fn ipc_send_and_get<R: AsyncBufRead + Unpin>(
    s_write: &mut RpcWriter,
    s_reader: &mut R,
    r_write: &mut RpcWriter,
    r_reader: &mut R,
    rpc_id: i64,
    src_path: &std::path::Path,
    out_dir: &std::path::Path,
) -> (GetResult, Vec<serde_json::Value>) {
    let send_params = serde_json::to_value(SendParams {
        paths: vec![src_path.to_string_lossy().into_owned()],
        to: None,
        note: None,
        lan_only: Some(true),
        ..Default::default()
    })
    .unwrap();
    let (send_res, _): (SendResult, _) =
        rpc_ok(s_write, s_reader, rpc_id, "send", Some(send_params)).await;
    assert_eq!(send_res.state, SendState::Queued);
    let ticket = send_res.ticket.expect("ticket missing");

    let get_params = serde_json::to_value(GetParams {
        ticket,
        out_dir: Some(out_dir.to_string_lossy().into_owned()),
        ..Default::default()
    })
    .unwrap();
    rpc_ok(r_write, r_reader, rpc_id, "get", Some(get_params)).await
}

async fn verify_handshake_status_and_doctor<R: AsyncBufRead + Unpin>(
    s_write: &mut RpcWriter,
    s_reader: &mut R,
    r_write: &mut RpcWriter,
    r_reader: &mut R,
) {
    let hs_params = serde_json::to_value(HandshakeParams {
        client_version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: IPC_PROTOCOL_VERSION,
    })
    .unwrap();
    let (hs_s, _): (Handshake, _) =
        rpc_ok(s_write, s_reader, 1, "handshake", Some(hs_params.clone())).await;
    assert_eq!(hs_s.protocol_version, IPC_PROTOCOL_VERSION);
    let (hs_r, _): (Handshake, _) =
        rpc_ok(r_write, r_reader, 1, "handshake", Some(hs_params)).await;
    assert_eq!(hs_r.protocol_version, IPC_PROTOCOL_VERSION);

    let (status, _): (StatusResult, _) = rpc_ok(s_write, s_reader, 2, "status", None).await;
    assert!(status.running);
    assert_eq!(status.version, env!("CARGO_PKG_VERSION"));

    let (doctor, _): (DoctorResult, _) = rpc_ok(s_write, s_reader, 3, "doctor", None).await;
    assert!(doctor.ok, "doctor checks failed: {doctor:?}");
    assert!(doctor.checks.iter().any(|c| c.name == "endpoint"));
    assert!(doctor.checks.iter().any(|c| c.name == "interfaces"));
    assert!(
        doctor
            .checks
            .iter()
            .any(|c| c.name == "relay" && c.detail.contains("lan-only"))
    );
}

async fn start_lan_pair(base: &std::path::Path) -> (arcd::StartedDaemon, arcd::StartedDaemon) {
    let sender_ipc = ipc_endpoint_path(base, "sender-e01");
    let recv_ipc = ipc_endpoint_path(base, "recv-e01");

    let sender = start_daemon(DaemonConfig {
        mode: NetworkMode::LanOnly,
        data_dir: Some(base.join("sender-data")),
        ipc_path: Some(sender_ipc),
        mdns: MdnsMode::ListenOnly,
        loopback_only: true,
        ..DaemonConfig::default()
    })
    .await
    .unwrap();

    let recv = start_daemon(DaemonConfig {
        mode: NetworkMode::LanOnly,
        data_dir: Some(base.join("recv-data")),
        ipc_path: Some(recv_ipc),
        mdns: MdnsMode::ListenOnly,
        loopback_only: true,
        ..DaemonConfig::default()
    })
    .await
    .unwrap();

    recv.transport
        .add_peer_addr(sender.transport.endpoint_addr());
    (sender, recv)
}

#[tokio::test]
async fn e01_e20_arcd_full_ipc_lan_transfer_and_sanitization() {
    let tmp = TempDir::new().unwrap();
    let src_dir = tmp.path().join("src");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&out_dir).unwrap();

    let (sender_daemon, recv_daemon) = start_lan_pair(tmp.path()).await;

    let (mut s_reader, mut s_write) = connect_ipc(&sender_daemon.ipc_path).await;
    let (mut r_reader, mut r_write) = connect_ipc(&recv_daemon.ipc_path).await;

    // 1. Handshake + Status + Doctor
    verify_handshake_status_and_doctor(&mut s_write, &mut s_reader, &mut r_write, &mut r_reader)
        .await;

    // 2. E01: Send random payload + get via IPC
    let random_payload = deterministic_bytes(192 * 1024 + 55, 2026);
    let random_hash = *blake3::hash(&random_payload).as_bytes();
    let random_src = src_dir.join("random-data.bin");
    fs::write(&random_src, &random_payload).unwrap();

    let (get_res_1, notifs_1) = ipc_send_and_get(
        &mut s_write,
        &mut s_reader,
        &mut r_write,
        &mut r_reader,
        4,
        &random_src,
        &out_dir,
    )
    .await;
    assert_eq!(get_res_1.files_received, 1);
    assert_eq!(
        get_res_1.bytes_received,
        u64::try_from(random_payload.len()).unwrap()
    );
    assert!(
        notifs_1
            .iter()
            .any(|n| n["method"] == "transfer.done" && n["params"]["ok"] == true),
        "expected transfer.done notification, got {notifs_1:?}"
    );
    assert_eq!(
        *blake3::hash(&fs::read(out_dir.join("random-data.bin")).unwrap()).as_bytes(),
        random_hash
    );

    // 3. E20: Send file with ANSI escape sequence and U+202E bidi override in filename
    // Windows NTFS forbids ASCII 0x1B in on-disk filenames, so exercise Unicode RLO on Windows.
    let tricky_payload = deterministic_bytes(32 * 1024 + 9, 999);
    let tricky_hash = *blake3::hash(&tricky_payload).as_bytes();
    #[cfg(windows)]
    let tricky_name = "evil_\u{202E}gpj.exe";
    #[cfg(not(windows))]
    let tricky_name = "evil_\x1b[31m\u{202E}gpj.exe";
    let tricky_src = src_dir.join(tricky_name);
    fs::write(&tricky_src, &tricky_payload).unwrap();

    let (get_res_2, notifs_2) = ipc_send_and_get(
        &mut s_write,
        &mut s_reader,
        &mut r_write,
        &mut r_reader,
        5,
        &tricky_src,
        &out_dir,
    )
    .await;
    assert_eq!(get_res_2.files_received, 1);
    assert!(notifs_2.iter().any(|n| n["method"] == "transfer.progress"));

    let sanitized_path = out_dir.join("evil_[U+202E]gpj.exe");
    assert!(sanitized_path.exists());
    assert_eq!(
        *blake3::hash(&fs::read(&sanitized_path).unwrap()).as_bytes(),
        tricky_hash
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&sanitized_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & 0o111, 0);
        assert_eq!(mode, 0o600);
    }

    // 4. Clean RPC shutdown on both daemons
    let (stop_s, _): (ShutdownResult, _) =
        rpc_ok(&mut s_write, &mut s_reader, 6, "shutdown", None).await;
    assert!(stop_s.stopping);
    let (stop_r, _): (ShutdownResult, _) =
        rpc_ok(&mut r_write, &mut r_reader, 4, "shutdown", None).await;
    assert!(stop_r.stopping);

    drop(s_write);
    drop(s_reader);
    drop(r_write);
    drop(r_reader);

    sender_daemon.shutdown().await.unwrap();
    recv_daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn i03_i04_i13_arcd_cli_version_env_fallback_and_ipc_guards() {
    // 1. `--version` exits 0 and prints daemon version
    let bin = env!("CARGO_BIN_EXE_arcd");
    let out = Command::new(bin).arg("--version").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(env!("CARGO_PKG_VERSION")));

    // 2. Missing $HOME and $XDG_DATA_HOME falls back cleanly (`I13`)
    let tmp = TempDir::new().unwrap();
    let mut env = HashMap::new();
    env.insert("TMPDIR", tmp.path().to_string_lossy().into_owned());
    let resolved = resolve_data_dir_with(None, |k| env.get(k).cloned()).unwrap();
    assert!(resolved.starts_with(tmp.path()));
    assert!(resolved.exists());

    // 3. Handshake version mismatch (`I03`) + 3-strike malformed JSON disconnect (`I04`)
    let ipc_path = ipc_endpoint_path(tmp.path(), "sec");
    let daemon = start_lan_daemon(tmp.path().join("daemon-data"), ipc_path.clone()).await;

    let (mut reader, mut write_half) = connect_ipc(&ipc_path).await;

    // Send incompatible handshake -> RPC_VERSION_MISMATCH (-32001)
    let bad_hs = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "handshake",
        "params": { "clientVersion": "99.0.0", "protocolVersion": 99 }
    });
    write_json_line(&mut write_half, &bad_hs).await.unwrap();
    let line = read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES)
        .await
        .unwrap()
        .unwrap();
    let resp: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(resp["error"]["code"], RPC_VERSION_MISMATCH);

    // Send 3 malformed JSON lines -> 3 error replies then daemon disconnects (`I04`)
    for _ in 0..3 {
        write_half.write_all(b"{not valid json\n").await.unwrap();
        write_half.flush().await.unwrap();
        let err_line = read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES)
            .await
            .unwrap()
            .unwrap();
        let err_val: serde_json::Value = serde_json::from_str(&err_line).unwrap();
        assert!(err_val.get("error").is_some());
    }
    let eof = read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES)
        .await
        .unwrap();
    assert!(eof.is_none(), "expected disconnect after 3 malformed lines");

    daemon.shutdown().await.unwrap();
}
