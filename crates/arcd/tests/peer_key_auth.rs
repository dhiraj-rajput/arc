#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use arc_core::CoreError;
use arc_proto::Ticket;
use arc_transport_iroh::{IrohConfig, IrohTransport, MdnsMode, NetworkMode};
use arcd::{DaemonConfig, StartedDaemon, start_daemon};
use iroh::EndpointAddr;
use tempfile::TempDir;

async fn start_lan_daemon(data_dir: PathBuf, ipc_path: PathBuf) -> StartedDaemon {
    start_daemon(DaemonConfig {
        mode: NetworkMode::LanOnly,
        data_dir: Some(data_dir),
        ipc_path: Some(ipc_path),
        mdns: MdnsMode::Off,
        loopback_only: true,
        ..DaemonConfig::default()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn e22_wrong_endpoint_key_fails_authentication_cleanly() {
    let tmp = TempDir::new().unwrap();
    let sender_data = tmp.path().join("sender-data");
    let recv_data = tmp.path().join("recv-data");
    let decoy_data = tmp.path().join("decoy-data");
    let src_dir = tmp.path().join("src");
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&out_dir).unwrap();

    let payload = b"top secret lan payload";
    let src_file = src_dir.join("secret.txt");
    fs::write(&src_file, payload).unwrap();

    #[cfg(unix)]
    let (sender_ipc, recv_ipc) = (tmp.path().join("sender.sock"), tmp.path().join("recv.sock"));
    #[cfg(windows)]
    let (sender_ipc, recv_ipc) = {
        let pid = std::process::id();
        (
            std::path::PathBuf::from(format!(r"\\.\pipe\arc-test-sender-{pid}-e22")),
            std::path::PathBuf::from(format!(r"\\.\pipe\arc-test-recv-{pid}-e22")),
        )
    };

    let sender_daemon = start_lan_daemon(sender_data, sender_ipc).await;
    let recv_daemon = start_lan_daemon(recv_data, recv_ipc).await;

    // Generate a completely separate valid Ed25519 endpoint identity as the wrong/mismatched key.
    let mut decoy_cfg = IrohConfig::lan_only(&decoy_data);
    decoy_cfg.loopback_only = true;
    decoy_cfg.mdns = MdnsMode::Off;
    let decoy = IrohTransport::bind(decoy_cfg).await.unwrap();
    let wrong_iroh_id = decoy.endpoint().id();
    let wrong_id_bytes = *wrong_iroh_id.as_bytes();
    decoy.shutdown().await.unwrap();

    // 1. Send legitimately on `sender_daemon` to get the real root hash, then forge a ticket
    //    claiming the wrong endpoint ID while routing UDP packets to `sender_daemon`'s real socket.
    let send_out = sender_daemon
        .engine
        .send(std::slice::from_ref(&src_file), None, None, true)
        .await
        .unwrap();
    let real_ticket_str = send_out.ticket.unwrap();
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let real_ticket = Ticket::decode(&real_ticket_str, now_unix).unwrap();

    let sender_real_addr = sender_daemon.transport.endpoint_addr();
    let mismatched_sender_addr =
        EndpointAddr::from_parts(wrong_iroh_id, sender_real_addr.addrs.iter().cloned());
    recv_daemon.transport.add_peer_addr(mismatched_sender_addr);

    let wrong_ticket = Ticket {
        endpoint_id: wrong_id_bytes,
        root_hash: real_ticket.root_hash,
        file_name: real_ticket.file_name,
        total_bytes: real_ticket.total_bytes,
        expires_at_unix: real_ticket.expires_at_unix,
    };
    let wrong_ticket_str = wrong_ticket.encode().unwrap();

    let get_err = recv_daemon
        .engine
        .get_by_ticket(&wrong_ticket_str, &out_dir)
        .await
        .unwrap_err();
    assert!(
        matches!(get_err, CoreError::DataPlane(_)),
        "expected DataPlane authentication failure, got: {get_err:?}"
    );
    assert_eq!(
        fs::read_dir(&out_dir).unwrap().count(),
        0,
        "no files should be written on failed peer authentication"
    );

    // 2. Also verify control-plane `send` (`arc/1` ALPN) to `wrong_id_bytes` pointed at `recv_daemon`'s
    //    real socket fails TLS peer verification cleanly.
    let recv_real_addr = recv_daemon.transport.endpoint_addr();
    let mismatched_recv_addr =
        EndpointAddr::from_parts(wrong_iroh_id, recv_real_addr.addrs.iter().cloned());
    sender_daemon.transport.add_peer_addr(mismatched_recv_addr);

    let send_err = sender_daemon
        .engine
        .send(&[src_file], Some(wrong_id_bytes), None, true)
        .await
        .unwrap_err();
    assert!(
        matches!(&send_err, CoreError::Undelivered { reason, .. } if reason.contains("certificate")),
        "expected a TLS authentication failure, got: {send_err:?}"
    );
    assert_eq!(recv_daemon.engine.pending_offers(), Vec::new());

    sender_daemon.shutdown().await.unwrap();
    recv_daemon.shutdown().await.unwrap();
}
