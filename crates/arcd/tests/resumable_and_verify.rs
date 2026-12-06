#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

//! Phase 2 `arcd` integration tests for persistence, startup reconciliation, janitor,
//! `verify`, `history`, `pause`/`resume`, `D18` local dedup, and enriched telemetry.
//!
//! `docs/ARC-PLAN.md` §10.3 catalog IDs covered:
//! - `C13`–`C14`: Startup reconciliation (promote finished destinations, clean vanished orphans, retain resumables)
//! - `D05`: Corrupted `.partial` file in `.arc-tmp` detected and recovered via verified `iroh-blobs` fetch
//! - `D12`: `pause` and `resume` RPC state transitions persisted across daemon restart
//! - `D18`: Local content-addressed dedup via `ArcStore` + `copy_or_reflink` without network transfer
//! - `L05`: History retention cap (`MAX_HISTORY_ENTRIES = 200`) and `limit` query parameter across restarts
//! - `L07`: Startup `.arc-tmp` janitor removes stale `.partial` files while keeping active resumable partials
//! - `arc verify`: `verify` RPC returns `ok: true` on intact file and `ok: false` after byte tampering

use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use arc_ipc::{
    GetParams, GetResult, Handshake, HandshakeParams, HistoryParams, HistoryResult,
    IPC_PROTOCOL_VERSION, LocalIpcStream, MAX_IPC_LINE_BYTES, SendParams, SendResult,
    TransferControlParams, TransferControlResult, VerifyParams, VerifyResult, read_bounded_line,
    write_json_line,
};
use arc_storage::{
    ArcStore, HistoryRecord, HistoryStatus, MAX_HISTORY_ENTRIES, RangeBitfield, ResumeRecord,
};
use arc_transport_iroh::{MdnsMode, NetworkMode};
use arcd::{DaemonConfig, StartedDaemon, start_daemon};
use tempfile::TempDir;
use tokio::io::{AsyncBufRead, BufReader, ReadHalf, WriteHalf};

type IpcClient = (
    BufReader<ReadHalf<LocalIpcStream>>,
    WriteHalf<LocalIpcStream>,
);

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

// Windows pipe names do not live in a directory.
#[cfg_attr(windows, allow(unused_variables))]
fn ipc_endpoint_path(base: &Path, label: &str) -> PathBuf {
    #[cfg(unix)]
    {
        base.join(format!("{label}.sock"))
    }
    #[cfg(windows)]
    {
        let pid = std::process::id();
        PathBuf::from(format!(r"\\.\pipe\arc-test-{label}-{pid}"))
    }
}

async fn connect_ipc(ipc_path: &Path) -> IpcClient {
    let (read_half, write_half) =
        tokio::io::split(LocalIpcStream::connect(ipc_path).await.unwrap());
    (BufReader::new(read_half), write_half)
}

async fn rpc_call<R: AsyncBufRead + Unpin, T: serde::de::DeserializeOwned>(
    writer: &mut WriteHalf<LocalIpcStream>,
    reader: &mut R,
    id: i64,
    method: &str,
    params: Option<serde_json::Value>,
) -> (T, Vec<serde_json::Value>) {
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
            if let Some(err) = val.get("error") {
                panic!("unexpected JSON-RPC error for {method}: {err}");
            }
            let result = serde_json::from_value::<T>(val["result"].clone()).unwrap();
            return (result, notifications);
        }
        notifications.push(val);
    }
}

async fn start_single_daemon(data_dir: PathBuf, ipc_path: PathBuf) -> StartedDaemon {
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

async fn send_file_and_plant_corrupt_partial(
    sender_client: &mut IpcClient,
    src_file: &Path,
    payload: &[u8],
    expected_hash: [u8; 32],
    out_dir_1: &Path,
) -> String {
    let send_params = serde_json::to_value(SendParams {
        paths: vec![src_file.to_string_lossy().into_owned()],
        to: None,
        note: None,
        lan_only: Some(true),
        ..Default::default()
    })
    .unwrap();
    let (send_res, _): (SendResult, _) = rpc_call(
        &mut sender_client.1,
        &mut sender_client.0,
        2,
        "send",
        Some(send_params),
    )
    .await;
    let ticket = send_res.ticket.unwrap();

    let partial_dir = out_dir_1.join(".arc-tmp");
    fs::create_dir_all(&partial_dir).unwrap();
    let hex_hash = blake3::Hash::from(expected_hash).to_hex();
    let mut corrupted = payload.to_vec();
    corrupted[512] ^= 0x5A;
    fs::write(partial_dir.join(format!("{hex_hash}.partial")), &corrupted).unwrap();
    ticket
}

async fn verify_intact_and_tampered_via_rpc(
    recv_client: &mut IpcClient,
    received_file: &Path,
    expected_len: u64,
) {
    let verify_params = serde_json::to_value(VerifyParams {
        path: received_file.to_string_lossy().into_owned(),
    })
    .unwrap();
    let (verify_ok, _): (VerifyResult, _) = rpc_call(
        &mut recv_client.1,
        &mut recv_client.0,
        4,
        "verify",
        Some(verify_params.clone()),
    )
    .await;
    assert!(verify_ok.ok, "expected verify ok=true: {verify_ok:?}");
    assert_eq!(verify_ok.expected_hash, verify_ok.actual_hash);
    assert_eq!(verify_ok.bytes, expected_len);

    let mut tampered = fs::read(received_file).unwrap();
    tampered[0] ^= 0xFF;
    fs::write(received_file, &tampered).unwrap();
    let (verify_bad, _): (VerifyResult, _) = rpc_call(
        &mut recv_client.1,
        &mut recv_client.0,
        6,
        "verify",
        Some(verify_params),
    )
    .await;
    assert!(!verify_bad.ok, "expected verify ok=false after tampering");
    assert_ne!(verify_bad.expected_hash, verify_bad.actual_hash);
}

async fn assert_handshake_caps(recv_client: &mut IpcClient) {
    let hs = serde_json::to_value(HandshakeParams {
        client_version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: IPC_PROTOCOL_VERSION,
    })
    .unwrap();
    let (hs_res, _): (Handshake, _) = rpc_call(
        &mut recv_client.1,
        &mut recv_client.0,
        1,
        "handshake",
        Some(hs),
    )
    .await;
    for cap in ["verify", "history", "pause", "resume"] {
        assert!(hs_res.capabilities.iter().any(|c| c == cap));
    }
}

async fn assert_history_after_restart(recv_data: PathBuf, recv_ipc: PathBuf) {
    let recv_restarted = start_single_daemon(recv_data, recv_ipc.clone()).await;
    let mut restarted_client = connect_ipc(&recv_ipc).await;

    let (hist_all, _): (HistoryResult, _) = rpc_call(
        &mut restarted_client.1,
        &mut restarted_client.0,
        7,
        "history",
        Some(serde_json::to_value(HistoryParams { limit: None }).unwrap()),
    )
    .await;
    assert_eq!(hist_all.entries.len(), 2);
    assert!(
        hist_all
            .entries
            .iter()
            .all(|e| e.status == "completed" && e.direction == "get")
    );

    let (hist_limited, _): (HistoryResult, _) = rpc_call(
        &mut restarted_client.1,
        &mut restarted_client.0,
        8,
        "history",
        Some(serde_json::to_value(HistoryParams { limit: Some(1) }).unwrap()),
    )
    .await;
    assert_eq!(hist_limited.entries.len(), 1);

    drop(restarted_client);
    recv_restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn verify_history_across_restart_d18_dedup_and_d05_recovery() {
    let tmp = TempDir::new().unwrap();
    let recv_data = tmp.path().join("recv-data");
    let src_dir = tmp.path().join("src");
    let out_dir_1 = tmp.path().join("out-1");
    let out_dir_2 = tmp.path().join("out-2");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&out_dir_1).unwrap();
    fs::create_dir_all(&out_dir_2).unwrap();

    let sender_ipc = ipc_endpoint_path(tmp.path(), "phase2-sender");
    let recv_ipc = ipc_endpoint_path(tmp.path(), "phase2-recv");
    let sender = start_single_daemon(tmp.path().join("sender-data"), sender_ipc.clone()).await;
    let recv = start_single_daemon(recv_data.clone(), recv_ipc.clone()).await;
    recv.transport
        .add_peer_addr(sender.transport.endpoint_addr());

    let mut sender_client = connect_ipc(&sender_ipc).await;
    let mut recv_client = connect_ipc(&recv_ipc).await;
    assert_handshake_caps(&mut recv_client).await;

    let payload = deterministic_bytes(96 * 1024 + 31, 4242);
    let expected_hash = *blake3::hash(&payload).as_bytes();
    let src_file = src_dir.join("report.bin");
    fs::write(&src_file, &payload).unwrap();

    let ticket = send_file_and_plant_corrupt_partial(
        &mut sender_client,
        &src_file,
        &payload,
        expected_hash,
        &out_dir_1,
    )
    .await;

    let get_params_1 = serde_json::to_value(GetParams {
        ticket: ticket.clone(),
        out_dir: Some(out_dir_1.to_string_lossy().into_owned()),
        ..Default::default()
    })
    .unwrap();
    let (get_res_1, notifs_1): (GetResult, _) = rpc_call(
        &mut recv_client.1,
        &mut recv_client.0,
        3,
        "get",
        Some(get_params_1),
    )
    .await;
    assert_eq!(get_res_1.files_received, 1);
    assert_eq!(get_res_1.bytes_received, payload.len() as u64);
    assert!(notifs_1.iter().any(|n| {
        n["method"] == "transfer.progress"
            && n["params"].get("throughputBytesPerSec").is_some()
            && n["params"].get("stalled").is_some()
            && n["params"].get("chunksVerified").is_some()
    }));

    let received_file = out_dir_1.join("report.bin");
    assert_eq!(
        *blake3::hash(&fs::read(&received_file).unwrap()).as_bytes(),
        expected_hash
    );

    // `D18` local dedup after sender shuts down.
    drop(sender_client);
    sender.shutdown().await.unwrap();

    let get_params_2 = serde_json::to_value(GetParams {
        ticket,
        out_dir: Some(out_dir_2.to_string_lossy().into_owned()),
        ..Default::default()
    })
    .unwrap();
    let (get_res_2, notifs_2): (GetResult, _) = rpc_call(
        &mut recv_client.1,
        &mut recv_client.0,
        5,
        "get",
        Some(get_params_2),
    )
    .await;
    assert_eq!(get_res_2.files_received, 1);
    assert_eq!(
        *blake3::hash(&fs::read(out_dir_2.join("report.bin")).unwrap()).as_bytes(),
        expected_hash
    );
    assert!(
        notifs_2
            .iter()
            .any(|n| n["method"] == "transfer.progress" && n["params"]["route"] == "local · dedup")
    );

    verify_intact_and_tampered_via_rpc(&mut recv_client, &received_file, payload.len() as u64)
        .await;

    drop(recv_client);
    recv.shutdown().await.unwrap();
    assert_history_after_restart(recv_data, recv_ipc).await;
}

struct SeededPaths {
    c14_dest: PathBuf,
    resumable_partial: PathBuf,
    stale_partial: PathBuf,
}

fn seed_store_for_reconcile_and_janitor(data_dir: &Path, dl_dir: &Path) -> SeededPaths {
    let tmp_dir = data_dir.join(".arc-tmp");
    fs::create_dir_all(&tmp_dir).unwrap();
    fs::create_dir_all(dl_dir).unwrap();

    let now_sys = SystemTime::now();
    let now_unix = now_sys.duration_since(UNIX_EPOCH).unwrap().as_secs();
    let two_days_ago = now_sys - Duration::from_hours(48);

    let c14_dest = dl_dir.join("c14-finished.bin");
    fs::write(&c14_dest, vec![0x42u8; 2048]).unwrap();

    let resumable_partial = tmp_dir.join("resumable.partial");
    fs::write(&resumable_partial, vec![0x11u8; 1024]).unwrap();

    let stale_partial = tmp_dir.join("stale-orphan.partial");
    {
        let mut f = File::create(&stale_partial).unwrap();
        f.write_all(b"stale").unwrap();
    }
    for p in [&stale_partial, &resumable_partial] {
        File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(two_days_ago)
            .unwrap();
    }

    let store = ArcStore::open(data_dir.join("arc.redb")).unwrap();
    for i in 0..205u64 {
        let ts = now_unix.saturating_sub(300).saturating_add(i);
        store
            .append_history(
                &HistoryRecord {
                    transfer_id: format!("hist-{i:03}"),
                    peer_id: "peer-a".to_owned(),
                    file_name: format!("file-{i}.bin"),
                    dest_path: dl_dir.join(format!("file-{i}.bin")),
                    total_bytes: 1024,
                    root_hash: [u8::try_from(i % 250).unwrap(); 32],
                    status: HistoryStatus::Completed,
                    completed_at_unix: ts,
                    error_reason: None,
                    files: Vec::new(),
                },
                ts,
            )
            .unwrap();
    }

    let bitfield_2 = RangeBitfield::new(2).to_bytes();
    let bitfield_4 = RangeBitfield::new(4).to_bytes();
    for (transfer_id, root_hash, temp_path, dest_path, total_bytes, chunk_count, bitfield_bytes) in [
        (
            "c14-tx",
            [0xC4; 32],
            tmp_dir.join("c14-missing.partial"),
            c14_dest.clone(),
            2048,
            2,
            bitfield_2,
        ),
        (
            "c13-orphan",
            [0xC3; 32],
            tmp_dir.join("vanished.partial"),
            dl_dir.join("vanished.bin"),
            4096,
            4,
            bitfield_4.clone(),
        ),
        (
            "d12-resumable",
            [0xD1; 32],
            resumable_partial.clone(),
            dl_dir.join("resumable.bin"),
            4096,
            4,
            bitfield_4,
        ),
    ] {
        store
            .upsert_resume(&ResumeRecord {
                transfer_id: transfer_id.to_owned(),
                root_hash,
                peer_id: "peer".to_owned(),
                file_name: "file.bin".to_owned(),
                total_bytes,
                chunk_size: 1024,
                chunk_count,
                bitfield_bytes,
                temp_path,
                dest_path,
                paused: false,
                created_at_unix: now_unix,
                updated_at_unix: now_unix,
                ticket: None,
                out_dir: None,
            })
            .unwrap();
    }

    SeededPaths {
        c14_dest,
        resumable_partial,
        stale_partial,
    }
}

#[tokio::test]
async fn l05_history_retention_cap_and_c13_c14_l07_startup_reconciliation_and_pause_resume_d12() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("daemon-data");
    let dl_dir = tmp.path().join("downloads");
    let seeded = seed_store_for_reconcile_and_janitor(&data_dir, &dl_dir);

    let ipc_path = ipc_endpoint_path(tmp.path(), "reconcile-d12");
    let daemon = start_single_daemon(data_dir.clone(), ipc_path.clone()).await;

    // L07 & C13 & C14 assertions after startup reconciliation + janitor.
    assert!(!seeded.stale_partial.exists());
    assert!(seeded.resumable_partial.exists());
    assert!(daemon.store.get_resume("c13-orphan").unwrap().is_none());
    assert!(daemon.store.get_resume("c14-tx").unwrap().is_none());
    assert!(daemon.store.get_resume("d12-resumable").unwrap().is_some());
    assert_ne!(
        daemon.store.find_history_by_path(&seeded.c14_dest).unwrap(),
        Vec::<HistoryRecord>::new()
    );

    let mut client = connect_ipc(&ipc_path).await;

    // L05: history capped at MAX_HISTORY_ENTRIES (200) and includes promoted `c14-tx`.
    let (hist, _): (HistoryResult, _) = rpc_call(
        &mut client.1,
        &mut client.0,
        1,
        "history",
        Some(serde_json::to_value(HistoryParams { limit: Some(500) }).unwrap()),
    )
    .await;
    assert_eq!(hist.entries.len(), MAX_HISTORY_ENTRIES);
    assert_eq!(hist.entries[0].transfer_id, "c14-tx");

    // D12: pause via RPC persists `paused = true` across daemon restart, then resume restores active state.
    let (paused_res, _): (TransferControlResult, _) = rpc_call(
        &mut client.1,
        &mut client.0,
        2,
        "pause",
        Some(
            serde_json::to_value(TransferControlParams {
                transfer_id: "d12-resumable".to_owned(),
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(paused_res.state, "paused");

    drop(client);
    daemon.shutdown().await.unwrap();

    let daemon_restarted = start_single_daemon(data_dir, ipc_path.clone()).await;
    assert!(
        daemon_restarted
            .store
            .get_resume("d12-resumable")
            .unwrap()
            .unwrap()
            .paused
    );

    let mut restarted_client = connect_ipc(&ipc_path).await;
    let (resumed_res, _): (TransferControlResult, _) = rpc_call(
        &mut restarted_client.1,
        &mut restarted_client.0,
        3,
        "resume",
        Some(
            serde_json::to_value(TransferControlParams {
                transfer_id: "d12-resumable".to_owned(),
            })
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(resumed_res.state, "transferring");
    assert!(
        !daemon_restarted
            .store
            .get_resume("d12-resumable")
            .unwrap()
            .unwrap()
            .paused
    );

    drop(restarted_client);
    daemon_restarted.shutdown().await.unwrap();
}
