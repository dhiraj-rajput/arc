#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

//! Shared integration test helpers for `arcd` tests.

use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use arc_ipc::{
    Handshake, HandshakeParams, IPC_PROTOCOL_VERSION, JSONRPC_VERSION, JsonRpcId, JsonRpcRequest,
    LocalIpcStream, MAX_IPC_LINE_BYTES, read_bounded_line, write_json_line,
};
use arc_transport_iroh::{MdnsMode, NetworkMode};
use arcd::{DaemonConfig, StartedDaemon, start_daemon};
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufRead, BufReader, ReadHalf, WriteHalf};

pub type RpcReader = BufReader<ReadHalf<LocalIpcStream>>;
pub type RpcWriter = WriteHalf<LocalIpcStream>;
pub type IpcClient = (RpcReader, RpcWriter);

#[cfg(windows)]
static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Generates an isolated Unix socket or Windows named pipe path under `base`.
#[cfg_attr(windows, allow(unused_variables))]
pub fn ipc_endpoint_path(base: &Path, label: &str) -> PathBuf {
    #[cfg(unix)]
    {
        base.join(format!("{label}.sock"))
    }
    #[cfg(windows)]
    {
        let pid = std::process::id();
        let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        PathBuf::from(format!(r"\\.\pipe\arc-test-{label}-{pid}-{seq}"))
    }
}

/// Generates deterministic non-compressible bytes for transfer integrity assertions.
pub fn deterministic_bytes(len: usize, seed: u64) -> Vec<u8> {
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

/// Starts a loopback-only LAN daemon using explicit `data_dir` and `ipc_path`.
pub async fn start_lan_daemon(data_dir: PathBuf, ipc_path: PathBuf) -> StartedDaemon {
    start_daemon(DaemonConfig {
        mode: NetworkMode::LanOnly,
        data_dir: Some(data_dir),
        ipc_path: Some(ipc_path),
        mdns: MdnsMode::Off,
        loopback_only: true,
        ..DaemonConfig::default()
    })
    .await
    .expect("start_daemon failed")
}

/// Starts a named loopback-only LAN daemon under `base/<name>`.
pub async fn start_loopback_daemon(base: &Path, name: &str) -> StartedDaemon {
    let data_dir = base.join(name);
    let ipc_path = ipc_endpoint_path(base, name);
    start_lan_daemon(data_dir, ipc_path).await
}

/// Connects to an `arcd` IPC endpoint without performing the initial handshake.
pub async fn connect_ipc(ipc_path: &Path) -> IpcClient {
    let stream = LocalIpcStream::connect(ipc_path)
        .await
        .expect("connect ipc");
    let (read_half, write_half) = tokio::io::split(stream);
    (BufReader::new(read_half), write_half)
}

/// Connects to an `arcd` IPC endpoint and completes the `"handshake"` RPC.
pub async fn connect_and_handshake(ipc_path: &Path) -> IpcClient {
    let (mut reader, mut writer) = connect_ipc(ipc_path).await;
    let (_hs, _): (Handshake, _) = rpc_ok(
        &mut writer,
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
    (reader, writer)
}

/// Sends a JSON-RPC request and collects intervening notifications until the matching response arrives.
pub async fn rpc_raw<R: AsyncBufRead + Unpin>(
    writer: &mut RpcWriter,
    reader: &mut R,
    id: i64,
    method: &str,
    params: Option<serde_json::Value>,
) -> (serde_json::Value, Vec<serde_json::Value>) {
    let req = JsonRpcRequest {
        jsonrpc: JSONRPC_VERSION.to_owned(),
        id: JsonRpcId::Number(id),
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
        .expect("unexpected EOF waiting for RPC response");
        let val: serde_json::Value = serde_json::from_str(&line).unwrap();
        if val.get("id").and_then(serde_json::Value::as_i64) == Some(id) {
            return (val, notifications);
        }
        notifications.push(val);
    }
}

/// Sends a JSON-RPC request, asserts no `"error"` object was returned, and deserializes `"result"`.
pub async fn rpc_ok<R: AsyncBufRead + Unpin, T: DeserializeOwned>(
    writer: &mut RpcWriter,
    reader: &mut R,
    id: i64,
    method: &str,
    params: Option<serde_json::Value>,
) -> (T, Vec<serde_json::Value>) {
    let (val, notifs) = rpc_raw(writer, reader, id, method, params).await;
    assert!(
        val.get("error").is_none(),
        "unexpected JSON-RPC error for {method}: {val}"
    );
    let parsed = serde_json::from_value::<T>(val["result"].clone()).unwrap();
    (parsed, notifs)
}
