#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

//! Phase 3 `arcd` tests covering CLI `--force-relay`/`--relay-url` flags, full `doctor` RPC checks,
//! `status.networkMode`, `E21` mode mismatch guards, and `"route.changed"` IPC notifications.

use std::time::Duration;

use arc_ipc::{
    DoctorParams, DoctorResult, Handshake, HandshakeParams, IPC_PROTOCOL_VERSION, LocalIpcStream,
    MAX_IPC_LINE_BYTES, RPC_INVALID_PARAMS, SendParams, StatusResult, read_bounded_line,
    write_json_line,
};
use arc_transport_iroh::{MdnsMode, NetworkMode, RouteKind, RouteTransition};
use arcd::cli::{CliAction, parse_args};
use arcd::{DaemonConfig, start_daemon};
use tempfile::TempDir;
use tokio::io::{AsyncBufRead, BufReader};
use tokio::net::TcpListener;

async fn rpc_raw<R: AsyncBufRead + Unpin>(
    writer: &mut tokio::io::WriteHalf<LocalIpcStream>,
    reader: &mut R,
    id: i64,
    method: &str,
    params: Option<serde_json::Value>,
) -> (serde_json::Value, Vec<serde_json::Value>) {
    let req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    write_json_line(writer, &req).await.unwrap();

    let mut notifications = Vec::new();
    loop {
        let line = read_bounded_line(reader, MAX_IPC_LINE_BYTES)
            .await
            .unwrap()
            .expect("unexpected EOF waiting for RPC response");
        let val: serde_json::Value = serde_json::from_str(&line).unwrap();
        if val.get("id").and_then(serde_json::Value::as_i64) == Some(id) {
            return (val, notifications);
        }
        notifications.push(val);
    }
}

#[test]
fn arcd_cli_force_relay_and_relay_url_parsing_and_conflicts() {
    let action = parse_args([
        "--force-relay".to_owned(),
        "--relay-url".to_owned(),
        "https://relay-a.example.org".to_owned(),
        "--relay-url=http://127.0.0.1:3340".to_owned(),
    ])
    .unwrap();
    let CliAction::Run(opts) = action else {
        panic!("expected Run");
    };
    assert!(opts.force_relay);
    assert_eq!(
        opts.relay_urls,
        vec![
            "https://relay-a.example.org".to_owned(),
            "http://127.0.0.1:3340".to_owned()
        ]
    );
    let cfg = DaemonConfig::from(opts);
    assert_eq!(cfg.mode, NetworkMode::ForceRelay);
    assert_eq!(cfg.mdns, MdnsMode::Off);

    assert!(
        parse_args(["--lan-only".to_owned(), "--force-relay".to_owned()]).is_err(),
        "--lan-only and --force-relay must conflict"
    );
    assert!(
        parse_args(["--relay-url".to_owned(), "ftp://invalid".to_owned()]).is_err(),
        "non-http(s) relay URL must fail"
    );

    let CliAction::Run(opts) = parse_args([
        "--port=7842".to_owned(),
        "--no-public-relays".to_owned(),
    ])
    .unwrap() else {
        panic!("expected Run");
    };
    assert_eq!(opts.port, Some(7842));
    let cfg = DaemonConfig::from(opts);
    assert!(!cfg.public_relay_fallback);
    assert_eq!(cfg.port, Some(7842));
    assert!(DaemonConfig::default().public_relay_fallback);
    for bad in ["0", "70000", "x"] {
        assert!(
            parse_args(["--port".to_owned(), bad.to_owned()]).is_err(),
            "--port {bad} must fail"
        );
    }
}

#[tokio::test]
async fn arcd_ipc_doctor_status_mode_and_force_relay_guard_e21() {
    let tmp = TempDir::new().unwrap();
    #[cfg(unix)]
    let lan_ipc = tmp.path().join("lan.sock");
    #[cfg(windows)]
    let lan_ipc = std::path::PathBuf::from(format!(r"\\.\pipe\arc-p3-lan-{}", std::process::id()));

    let lan_daemon = start_daemon(DaemonConfig {
        mode: NetworkMode::LanOnly,
        data_dir: Some(tmp.path().join("lan-data")),
        ipc_path: Some(lan_ipc.clone()),
        mdns: MdnsMode::Off,
        loopback_only: true,
        ..DaemonConfig::default()
    })
    .await
    .unwrap();

    let stream = LocalIpcStream::connect(&lan_ipc).await.unwrap();
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);

    let (hs_val, _) = rpc_raw(
        &mut write_half,
        &mut reader,
        1,
        "handshake",
        Some(
            serde_json::to_value(HandshakeParams {
                client_version: env!("CARGO_PKG_VERSION").to_owned(),
                protocol_version: IPC_PROTOCOL_VERSION,
            })
            .unwrap(),
        ),
    )
    .await;
    let hs: Handshake = serde_json::from_value(hs_val["result"].clone()).unwrap();
    assert!(hs.capabilities.iter().any(|c| c == "route-events"));
    assert!(hs.capabilities.iter().any(|c| c == "lan-only"));

    let (status_val, _) = rpc_raw(&mut write_half, &mut reader, 2, "status", None).await;
    let status: StatusResult = serde_json::from_value(status_val["result"].clone()).unwrap();
    assert_eq!(status.network_mode.as_deref(), Some("lan-only"));

    let (doc_val, _) = rpc_raw(
        &mut write_half,
        &mut reader,
        3,
        "doctor",
        Some(
            serde_json::to_value(DoctorParams {
                peer: Some(lan_daemon.transport.endpoint_id_hex()),
                probe_relay: Some(false),
            })
            .unwrap(),
        ),
    )
    .await;
    let doc: DoctorResult = serde_json::from_value(doc_val["result"].clone()).unwrap();
    assert!(doc.checks.iter().any(|c| c.name == "udp_gso_gro"));
    assert!(doc.checks.iter().any(|c| c.name == "test_peer"));

    // Requesting forceRelay on a non-force-relay daemon must fail cleanly (`RPC_INVALID_PARAMS`).
    let (err_val, _) = rpc_raw(
        &mut write_half,
        &mut reader,
        4,
        "send",
        Some(
            serde_json::to_value(SendParams {
                paths: vec!["/tmp/any".to_owned()],
                force_relay: Some(true),
                ..Default::default()
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(
        err_val["error"]["code"].as_i64(),
        Some(i64::from(RPC_INVALID_PARAMS))
    );

    drop(write_half);
    drop(reader);
    lan_daemon.shutdown().await.unwrap();
}

#[tokio::test]
async fn arcd_force_relay_mode_and_route_changed_events() {
    let tmp = TempDir::new().unwrap();
    let relay_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_addr = relay_listener.local_addr().unwrap();
    let relay_task =
        tokio::spawn(async move { while let Ok((_sock, _)) = relay_listener.accept().await {} });

    #[cfg(unix)]
    let fr_ipc = tmp.path().join("fr.sock");
    #[cfg(windows)]
    let fr_ipc = std::path::PathBuf::from(format!(r"\\.\pipe\arc-p3-fr-{}", std::process::id()));

    let fr_daemon = start_daemon(DaemonConfig {
        mode: NetworkMode::ForceRelay,
        relay_urls: vec![format!("http://{relay_addr}")],
        relay_token: None,
        public_relay_fallback: false,
        port: None,
        data_dir: Some(tmp.path().join("fr-data")),
        ipc_path: Some(fr_ipc.clone()),
        mdns: MdnsMode::Off,
        loopback_only: false,
    })
    .await
    .unwrap();
    assert!(fr_daemon.transport.is_force_relay());
    assert_eq!(fr_daemon.transport.endpoint().bound_sockets(), Vec::new());

    let fr_stream = LocalIpcStream::connect(&fr_ipc).await.unwrap();
    let (fr_read, mut fr_write) = tokio::io::split(fr_stream);
    let mut fr_reader = BufReader::new(fr_read);

    // Complete handshake first so `handle_connection` has subscribed to events.
    let _ = rpc_raw(
        &mut fr_write,
        &mut fr_reader,
        9,
        "handshake",
        Some(
            serde_json::to_value(HandshakeParams {
                client_version: env!("CARGO_PKG_VERSION").to_owned(),
                protocol_version: IPC_PROTOCOL_VERSION,
            })
            .unwrap(),
        ),
    )
    .await;

    fr_daemon
        .engine
        .events()
        .emit_route_changed(&RouteTransition {
            peer: [0xAB; 32],
            from: Some(RouteKind::Relay),
            to: RouteKind::DirectLan,
            rtt_ms: Some(3),
            upgraded: true,
        });

    let notif_line = tokio::time::timeout(
        Duration::from_secs(5),
        read_bounded_line(&mut fr_reader, MAX_IPC_LINE_BYTES),
    )
    .await
    .expect("timed out waiting for route.changed")
    .unwrap()
    .expect("unexpected EOF waiting for route.changed");
    let notif_val: serde_json::Value = serde_json::from_str(&notif_line).unwrap();
    assert_eq!(notif_val["method"], "route.changed");
    assert_eq!(notif_val["params"]["fromRoute"], "relay");
    assert_eq!(notif_val["params"]["toRoute"], "direct · LAN");
    assert_eq!(notif_val["params"]["upgraded"], true);

    let (fr_status_val, _) = rpc_raw(&mut fr_write, &mut fr_reader, 10, "status", None).await;
    let fr_status: StatusResult = serde_json::from_value(fr_status_val["result"].clone()).unwrap();
    assert_eq!(fr_status.network_mode.as_deref(), Some("force-relay"));

    drop(fr_write);
    drop(fr_reader);
    relay_task.abort();
    fr_daemon.shutdown().await.unwrap();
}
