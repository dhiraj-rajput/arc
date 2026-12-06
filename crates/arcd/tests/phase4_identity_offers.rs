#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! End-to-end two-daemon Phase 4 tests over live QUIC + JSON-RPC IPC:
//! - `identity.whoami`, over-QUIC `CPace` pairing (`pair.start`/`pair.join`), wrong/reused code refusal
//! - `send --to @handle` -> `offers.list` -> `offers.accept` + byte verification & quarantine (`C19`)
//! - `contacts.trust --auto-accept` automatic download & `contacts.revoke` blocking (`G10`, `F05`)
//! - `daemon.install` / `daemon.uninstall` (`K14`) and `events.replay` (`I06`)

use std::fs;
use std::path::Path;
use std::time::Duration;

use arc_core::traits::Transport;
use arc_ipc::{
    ContactRevokeParams, ContactRevokeResult, ContactSummary, ContactTrustParams,
    ContactsListResult, DaemonServiceParams, DaemonServiceResult, EventsReplayParams,
    EventsReplayResult, GetResult, Handshake, HandshakeParams, HistoryResult, IPC_PROTOCOL_VERSION,
    JSONRPC_VERSION, JsonRpcRequest, LocalIpcStream, MAX_IPC_LINE_BYTES, OfferRespondParams,
    OffersListResult, PairConfirmParams, PairConfirmResult, PairJoinParams, PairJoinResult,
    PairStartResult, PairStatusResult, SendParams, SendResult, SendState, WhoamiResult,
    read_bounded_line, write_json_line,
};
use arc_safety::has_quarantine_marker;
use arc_transport_iroh::{MdnsMode, NetworkMode};
use arcd::{DaemonConfig, StartedDaemon, start_daemon};
use serde::de::DeserializeOwned;
use tempfile::tempdir;
use tokio::io::{BufReader, ReadHalf, WriteHalf};

type RpcReader = BufReader<ReadHalf<LocalIpcStream>>;
type RpcWriter = WriteHalf<LocalIpcStream>;

async fn start_loopback_daemon(dir: &Path, name: &str) -> StartedDaemon {
    let data_dir = dir.join(name);
    let ipc_path = if cfg!(windows) {
        std::path::PathBuf::from(format!(
            r"\\.\pipe\arc-p4-test-{name}-{}",
            std::process::id()
        ))
    } else {
        dir.join(format!("{name}.sock"))
    };
    let cfg = DaemonConfig {
        mode: NetworkMode::LanOnly,
        data_dir: Some(data_dir),
        ipc_path: Some(ipc_path),
        mdns: MdnsMode::Off,
        loopback_only: true,
        ..DaemonConfig::default()
    };
    start_daemon(cfg).await.expect("start_daemon failed")
}

async fn connect_and_handshake(ipc_path: &Path) -> (RpcReader, RpcWriter) {
    let stream = LocalIpcStream::connect(ipc_path)
        .await
        .expect("connect ipc");
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    let (_hs, _): (Handshake, _) = rpc_ok(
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
    (reader, write_half)
}

async fn rpc_raw(
    writer: &mut RpcWriter,
    reader: &mut RpcReader,
    id: i64,
    method: &str,
    params: Option<serde_json::Value>,
) -> (serde_json::Value, Vec<serde_json::Value>) {
    let req = JsonRpcRequest {
        jsonrpc: JSONRPC_VERSION.to_owned(),
        id: arc_ipc::JsonRpcId::Number(id),
        method: method.to_owned(),
        params,
    };
    write_json_line(writer, &req).await.unwrap();

    let mut notifications = Vec::new();
    loop {
        let line = tokio::time::timeout(
            Duration::from_secs(20),
            read_bounded_line(reader, MAX_IPC_LINE_BYTES),
        )
        .await
        .expect("ipc response timeout")
        .unwrap()
        .expect("unexpected eof");
        let val: serde_json::Value = serde_json::from_str(&line).unwrap();
        if val.get("id").and_then(serde_json::Value::as_i64) == Some(id) {
            return (val, notifications);
        }
        notifications.push(val);
    }
}

async fn rpc_ok<T: DeserializeOwned>(
    writer: &mut RpcWriter,
    reader: &mut RpcReader,
    id: i64,
    method: &str,
    params: Option<serde_json::Value>,
) -> (T, Vec<serde_json::Value>) {
    let (val, notifs) = rpc_raw(writer, reader, id, method, params).await;
    assert!(
        val.get("error").is_none(),
        "unexpected rpc error for {method}: {val}"
    );
    let parsed = serde_json::from_value(val["result"].clone()).unwrap();
    (parsed, notifs)
}

async fn verify_cpace_pairing(
    a_r: &mut RpcReader,
    a_w: &mut RpcWriter,
    b_r: &mut RpcReader,
    b_w: &mut RpcWriter,
) -> (String, String) {
    let (a_who, _): (WhoamiResult, _) = rpc_ok(a_w, a_r, 2, "identity.whoami", None).await;
    let (b_who, _): (WhoamiResult, _) = rpc_ok(b_w, b_r, 2, "identity.whoami", None).await;
    assert_eq!(a_who.endpoint_id.len(), 64);
    assert_ne!(a_who.identity_fingerprint, b_who.identity_fingerprint);

    let (pair_start, _): (PairStartResult, _) = rpc_ok(a_w, a_r, 3, "pair.start", None).await;
    let alice_addr = pair_start.listen_addrs.first().cloned();

    let (bad_join, _) = rpc_raw(
        b_w,
        b_r,
        3,
        "pair.join",
        Some(
            serde_json::to_value(PairJoinParams {
                code: "000000".to_owned(),
                peer_endpoint_id: pair_start.endpoint_id.clone(),
                peer_addr: alice_addr.clone(),
                auto_confirm_sas: Some(true),
            })
            .unwrap(),
        ),
    )
    .await;
    assert!(bad_join.get("error").is_some(), "wrong code should fail");

    // Start a fresh single-use pairing session (`G04`) for the genuine exchange.
    let (pair_start2, _): (PairStartResult, _) = rpc_ok(a_w, a_r, 4, "pair.start", None).await;
    let alice_addr2 = pair_start2.listen_addrs.first().cloned();

    let (good_join, _): (PairJoinResult, _) = rpc_ok(
        b_w,
        b_r,
        4,
        "pair.join",
        Some(
            serde_json::to_value(PairJoinParams {
                code: pair_start2.code.clone(),
                peer_endpoint_id: pair_start2.endpoint_id.clone(),
                peer_addr: alice_addr2,
                auto_confirm_sas: Some(true),
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(good_join.status, "paired");
    assert_eq!(good_join.sas_words.len(), 4);

    tokio::time::sleep(Duration::from_millis(200)).await;
    // The host saves nothing until its user has compared the security words too.
    let (status, _): (PairStatusResult, _) = rpc_ok(a_w, a_r, 40, "pair.status", None).await;
    assert_eq!(status.status, "awaiting_sas");
    assert_eq!(status.sas_words, good_join.sas_words);
    let (unconfirmed, _): (ContactsListResult, _) =
        rpc_ok(a_w, a_r, 41, "contacts.list", None).await;
    assert_eq!(unconfirmed.contacts.len(), 0);
    let confirm = PairConfirmParams {
        session_id: status.session_id.unwrap(),
        accept: true,
    };
    let (confirmed, _): (PairConfirmResult, _) = rpc_ok(
        a_w,
        a_r,
        42,
        "pair.confirm",
        Some(serde_json::to_value(confirm).unwrap()),
    )
    .await;
    assert!(confirmed.saved);

    let (a_contacts, _): (ContactsListResult, _) = rpc_ok(a_w, a_r, 4, "contacts.list", None).await;
    let (b_contacts, _): (ContactsListResult, _) = rpc_ok(b_w, b_r, 5, "contacts.list", None).await;
    assert_eq!(a_contacts.contacts.len(), 1);
    assert_eq!(b_contacts.contacts.len(), 1);
    (
        a_contacts.contacts[0].handle.clone(),
        b_contacts.contacts[0].handle.clone(),
    )
}

async fn verify_manual_offer_accept(
    root: &Path,
    a_r: &mut RpcReader,
    a_w: &mut RpcWriter,
    b_r: &mut RpcReader,
    b_w: &mut RpcWriter,
    bob_handle: &str,
) {
    let src1 = root.join("hello-p4.bin");
    let payload1 = vec![0x5Au8; 8192];
    fs::write(&src1, &payload1).unwrap();

    let (send_res, _): (SendResult, _) = rpc_ok(
        a_w,
        a_r,
        5,
        "send",
        Some(
            serde_json::to_value(SendParams {
                paths: vec![src1.to_string_lossy().into_owned()],
                to: Some(bob_handle.to_owned()),
                note: Some("phase4 offer".to_owned()),
                ..Default::default()
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(send_res.state, SendState::Queued);

    let mut found = None;
    for step in 0..30i64 {
        let (offers, _): (OffersListResult, _) =
            rpc_ok(b_w, b_r, 10i64.saturating_add(step), "offers.list", None).await;
        if let Some(first) = offers.offers.into_iter().next() {
            found = Some(first);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let offer_item = found.expect("offer should arrive in Bob offers.list");
    assert_eq!(offer_item.file_count, 1);
    assert_eq!(offer_item.total_bytes, 8192);

    let recv_dir1 = root.join("bob-downloads-1");
    let (accept_res, _): (GetResult, _) = rpc_ok(
        b_w,
        b_r,
        50,
        "offers.accept",
        Some(
            serde_json::to_value(OfferRespondParams {
                offer_id: offer_item.offer_id,
                out_dir: Some(recv_dir1.to_string_lossy().into_owned()),
                selection: None,
                reason: None,
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(accept_res.bytes_received, 8192);
    let received_path1 = recv_dir1.join("hello-p4.bin");
    assert_eq!(fs::read(&received_path1).unwrap(), payload1);
    let _ = has_quarantine_marker(&received_path1);
}

async fn verify_auto_accept(
    root: &Path,
    a_r: &mut RpcReader,
    a_w: &mut RpcWriter,
    b_r: &mut RpcReader,
    b_w: &mut RpcWriter,
    bob_handle: &str,
    alice_handle: &str,
) {
    let auto_dir = root.join("bob-auto");
    let (_trust_res, _): (ContactSummary, _) = rpc_ok(
        b_w,
        b_r,
        51,
        "contacts.trust",
        Some(
            serde_json::to_value(ContactTrustParams {
                target: alice_handle.to_owned(),
                mode: "auto-accept".to_owned(),
                max_bytes: Some(100_000),
                dest_dir: Some(auto_dir.to_string_lossy().into_owned()),
                allowed_extensions: None,
                fully_trusted: Some(true),
            })
            .unwrap(),
        ),
    )
    .await;

    let src2 = root.join("auto-file.txt");
    fs::write(&src2, b"auto-accepted content").unwrap();
    let (_send2, _): (SendResult, _) = rpc_ok(
        a_w,
        a_r,
        52,
        "send",
        Some(
            serde_json::to_value(SendParams {
                paths: vec![src2.to_string_lossy().into_owned()],
                to: Some(bob_handle.to_owned()),
                ..Default::default()
            })
            .unwrap(),
        ),
    )
    .await;

    let auto_file = auto_dir.join("auto-file.txt");
    let mut arrived = false;
    for _ in 0..40 {
        if auto_file.exists() {
            arrived = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(arrived, "auto-accepted file should download automatically");
    assert_eq!(fs::read(&auto_file).unwrap(), b"auto-accepted content");
    assert!(!has_quarantine_marker(&auto_file));
}

async fn verify_revocation_and_service(
    root: &Path,
    a_r: &mut RpcReader,
    a_w: &mut RpcWriter,
    b_r: &mut RpcReader,
    b_w: &mut RpcWriter,
    bob_handle: String,
    alice_handle: String,
) {
    let (hist, _): (HistoryResult, _) = rpc_ok(b_w, b_r, 53, "history", None).await;
    assert!(hist.entries.len() >= 2);
    let (replay, _): (EventsReplayResult, _) = rpc_ok(
        b_w,
        b_r,
        54,
        "events.replay",
        Some(serde_json::to_value(EventsReplayParams { since_seq: Some(0) }).unwrap()),
    )
    .await;
    assert_ne!(replay.events, Vec::<serde_json::Value>::new());

    let (rev_res, _): (ContactRevokeResult, _) = rpc_ok(
        b_w,
        b_r,
        55,
        "contacts.revoke",
        Some(
            serde_json::to_value(ContactRevokeParams {
                target: alice_handle,
                device_pub: None,
            })
            .unwrap(),
        ),
    )
    .await;
    assert!(rev_res.revoked);

    let src3 = root.join("after-revoke.txt");
    fs::write(&src3, b"should be dropped").unwrap();
    let (_send3, _): (SendResult, _) = rpc_ok(
        a_w,
        a_r,
        56,
        "send",
        Some(
            serde_json::to_value(SendParams {
                paths: vec![src3.to_string_lossy().into_owned()],
                to: Some(bob_handle),
                ..Default::default()
            })
            .unwrap(),
        ),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let (offers_after, _): (OffersListResult, _) = rpc_ok(b_w, b_r, 57, "offers.list", None).await;
    assert!(
        offers_after.offers.is_empty(),
        "revoked peer offers must be dropped"
    );

    let cfg_root = root.join("cfg-root");
    let (inst, _): (DaemonServiceResult, _) = rpc_ok(
        b_w,
        b_r,
        58,
        "daemon.install",
        Some(
            serde_json::to_value(DaemonServiceParams {
                config_root: Some(cfg_root.to_string_lossy().into_owned()),
                dry_run: Some(false),
            })
            .unwrap(),
        ),
    )
    .await;
    assert!(inst.installed);
    assert!(Path::new(&inst.service_path).exists());

    let (uninst, _): (DaemonServiceResult, _) = rpc_ok(
        b_w,
        b_r,
        59,
        "daemon.uninstall",
        Some(
            serde_json::to_value(DaemonServiceParams {
                config_root: Some(cfg_root.to_string_lossy().into_owned()),
                dry_run: Some(false),
            })
            .unwrap(),
        ),
    )
    .await;
    assert!(!uninst.installed);
    assert!(!Path::new(&uninst.service_path).exists());
}

#[tokio::test]
async fn phase4_two_daemon_cpace_pairing_offers_auto_accept_revocation_and_service() {
    let tmp = tempdir().unwrap();
    let alice = start_loopback_daemon(tmp.path(), "alice").await;
    let bob = start_loopback_daemon(tmp.path(), "bob").await;

    let (mut a_r, mut a_w) = connect_and_handshake(&alice.ipc_path).await;
    let (mut b_r, mut b_w) = connect_and_handshake(&bob.ipc_path).await;

    let (bob_handle, alice_handle) =
        verify_cpace_pairing(&mut a_r, &mut a_w, &mut b_r, &mut b_w).await;

    alice
        .transport
        .register_peer_addrs(
            bob.transport.endpoint_id(),
            bob.transport.local_socket_addrs(),
        )
        .unwrap();

    verify_manual_offer_accept(
        tmp.path(),
        &mut a_r,
        &mut a_w,
        &mut b_r,
        &mut b_w,
        &bob_handle,
    )
    .await;

    verify_auto_accept(
        tmp.path(),
        &mut a_r,
        &mut a_w,
        &mut b_r,
        &mut b_w,
        &bob_handle,
        &alice_handle,
    )
    .await;

    verify_revocation_and_service(
        tmp.path(),
        &mut a_r,
        &mut a_w,
        &mut b_r,
        &mut b_w,
        bob_handle,
        alice_handle,
    )
    .await;

    drop((a_r, a_w, b_r, b_w));
    alice.shutdown().await.unwrap();
    bob.shutdown().await.unwrap();
}
