#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]
// Most cases here exercise Unix sockets; Windows builds only part of this file.
#![cfg_attr(windows, allow(unused_imports, unused_variables))]

use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

#[cfg(feature = "ts-export")]
use arc_ipc::export_ts_bindings;
use arc_ipc::{
    HandshakeParams, IPC_PROTOCOL_VERSION, IncomingFrame, IpcError, IpcLineReader,
    LocalIpcListener, LocalIpcStream, MAX_IPC_LINE_BYTES, MAX_MALFORMED_JSON_STRIKES,
    check_handshake, read_bounded_line, resolve_ipc_endpoint_with, write_json_line,
};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncWriteExt, BufReader, ReadBuf};

#[test]
fn i13_endpoint_resolution_fallbacks() {
    let mut env = HashMap::new();
    env.insert("XDG_RUNTIME_DIR", "/run/user/1000");
    let p = resolve_ipc_endpoint_with(|k| env.get(k).map(|v| (*v).to_owned())).unwrap();
    #[cfg(unix)]
    assert_eq!(p, Path::new("/run/user/1000/arc/arcd.sock"));

    env.clear();
    env.insert("TMPDIR", "/tmp/custom");
    let p_fallback = resolve_ipc_endpoint_with(|k| env.get(k).map(|v| (*v).to_owned())).unwrap();
    #[cfg(unix)]
    {
        let s = p_fallback.to_string_lossy();
        assert!(s.starts_with("/tmp/custom/arc-"));
        assert!(s.ends_with("/arcd.sock"));
    }

    env.insert("ARC_IPC_PATH", "/custom/arc.sock");
    let p_explicit = resolve_ipc_endpoint_with(|k| env.get(k).map(|v| (*v).to_owned())).unwrap();
    assert_eq!(p_explicit, Path::new("/custom/arc.sock"));
}

#[cfg(unix)]
#[tokio::test]
async fn i01_i02_stale_socket_cleanup_and_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let sock_dir = dir.path().join("runtime");
    let sock_path = sock_dir.join("arcd.sock");

    // Create an inactive/stale Unix socket file (simulate crashed daemon).
    {
        let _stale = std::os::unix::net::UnixListener::bind(&sock_path)
            .or_else(|_| {
                std::fs::create_dir_all(&sock_dir)?;
                std::os::unix::net::UnixListener::bind(&sock_path)
            })
            .unwrap();
    }
    assert!(sock_path.exists());

    // Binding LocalIpcListener cleans stale socket and applies 0700 dir / 0600 socket permissions.
    let mut listener = LocalIpcListener::bind(&sock_path).await.unwrap();
    let dir_mode = std::fs::metadata(&sock_dir).unwrap().permissions().mode() & 0o777;
    let sock_mode = std::fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700);
    assert_eq!(sock_mode, 0o600);

    // Binding while live daemon is listening fails with AlreadyRunning.
    let live_err = LocalIpcListener::bind(&sock_path).await.unwrap_err();
    assert!(matches!(live_err, IpcError::AlreadyRunning { .. }));

    // Client connects and exchanges a JSON-RPC request/response cleanly.
    let client_path = sock_path.clone();
    let client_task = tokio::spawn(async move {
        let mut client = LocalIpcStream::connect(&client_path).await.unwrap();
        let req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "status"
        });
        write_json_line(&mut client, &req).await.unwrap();
        let mut reader = BufReader::new(client);
        let resp_line = read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES)
            .await
            .unwrap()
            .unwrap();
        assert!(resp_line.contains("\"running\":true"));
    });

    // Accept loop skips the short-lived liveness probe connection from `bind` above.
    loop {
        let server_stream = listener.accept().await.unwrap();
        let (read_half, mut write_half) = tokio::io::split(server_stream);
        let mut reader = IpcLineReader::new(read_half);
        if let Some(frame) = reader.next_frame().await.unwrap() {
            let IncomingFrame::Request(req) = frame else {
                panic!("expected valid Request");
            };
            assert_eq!(req.method, "status");
            write_json_line(
                &mut write_half,
                &serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "result": { "running": true, "version": "0.1.0", "uptimeSecs": 1, "activeTransfers": 0 }
                }),
            )
            .await
            .unwrap();
            break;
        }
    }

    client_task.await.unwrap();
}

#[test]
fn i03_handshake_version_mismatch_checks() {
    let ok_params = HandshakeParams {
        client_version: "0.1.4".to_owned(),
        protocol_version: IPC_PROTOCOL_VERSION,
    };
    let hs = check_handshake(&ok_params, "0.1.0", vec!["send".to_owned()]).unwrap();
    assert_eq!(hs.protocol_version, IPC_PROTOCOL_VERSION);

    // Protocol version mismatch.
    let bad_proto = HandshakeParams {
        client_version: "0.1.0".to_owned(),
        protocol_version: IPC_PROTOCOL_VERSION + 1,
    };
    let err = check_handshake(&bad_proto, "0.1.0", vec![]).unwrap_err();
    assert!(matches!(err, IpcError::VersionMismatch { .. }));

    // Minor mismatch in 0.x semver.
    let bad_minor = HandshakeParams {
        client_version: "0.2.0".to_owned(),
        protocol_version: IPC_PROTOCOL_VERSION,
    };
    let err = check_handshake(&bad_minor, "0.1.0", vec![]).unwrap_err();
    assert!(matches!(err, IpcError::VersionMismatch { .. }));

    // Major mismatch in >=1.x semver.
    let bad_major = HandshakeParams {
        client_version: "2.0.0".to_owned(),
        protocol_version: IPC_PROTOCOL_VERSION,
    };
    let err = check_handshake(&bad_major, "1.0.0", vec![]).unwrap_err();
    assert!(matches!(err, IpcError::VersionMismatch { .. }));
}

#[tokio::test]
async fn i04_three_strike_malformed_json_disconnects() {
    let payload = b"not-json\n{\"jsonrpc\":\"1.0\",\"id\":1,\"method\":\"x\"}\n{broken\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"status\"}\n";
    let mut reader = IpcLineReader::new(Cursor::new(payload.as_slice()));

    let f1 = reader.next_frame().await.unwrap().unwrap();
    assert!(matches!(
        f1,
        IncomingFrame::MalformedStrike { strikes: 1, .. }
    ));

    let f2 = reader.next_frame().await.unwrap().unwrap();
    assert!(matches!(
        f2,
        IncomingFrame::MalformedStrike { strikes: 2, .. }
    ));

    let f3 = reader.next_frame().await.unwrap().unwrap();
    assert!(matches!(
        f3,
        IncomingFrame::FatalMalformed {
            strikes,
            ..
        } if strikes == MAX_MALFORMED_JSON_STRIKES
    ));

    // Subsequent read refuses to process further lines on the poisoned connection.
    let err = reader.next_frame().await.unwrap_err();
    assert!(matches!(
        err,
        IpcError::TooManyMalformedLines { strikes: 3 }
    ));
}

struct EndlessBytesReader {
    bytes_yielded: usize,
    max_total: usize,
}

impl AsyncRead for EndlessBytesReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.bytes_yielded >= self.max_total {
            return Poll::Ready(Ok(()));
        }
        let chunk = buf
            .remaining()
            .min(65_536)
            .min(self.max_total - self.bytes_yielded);
        let filled = vec![b'a'; chunk];
        buf.put_slice(&filled);
        self.bytes_yielded += chunk;
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn i05_oversized_line_rejected_before_buffering_past_cap() {
    // 10 MiB stream with no newline: must fail shortly after crossing MAX_IPC_LINE_BYTES.
    let endless = EndlessBytesReader {
        bytes_yielded: 0,
        max_total: 10 * 1024 * 1024,
    };
    let mut reader = BufReader::new(endless);
    let err = read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        IpcError::LineTooLarge {
            max: MAX_IPC_LINE_BYTES
        }
    ));
    // Verify we stopped near 1 MiB rather than buffering anywhere close to 10 MiB.
    assert!(reader.get_ref().bytes_yielded <= MAX_IPC_LINE_BYTES + 65_536);
}

#[cfg(unix)]
#[tokio::test]
async fn i07_concurrent_clients_receive_events() {
    let dir = TempDir::new().unwrap();
    let sock_path = dir.path().join("ipc").join("arcd.sock");
    let listener = Arc::new(tokio::sync::Mutex::new(
        LocalIpcListener::bind(&sock_path).await.unwrap(),
    ));

    let server_listener = Arc::clone(&listener);
    let server_task = tokio::spawn(async move {
        let mut client_tasks = Vec::new();
        for idx in 0..2 {
            let stream = server_listener.lock().await.accept().await.unwrap();
            client_tasks.push(tokio::spawn(async move {
                let (read_half, mut write_half) = tokio::io::split(stream);
                let mut reader = IpcLineReader::new(read_half);
                if let Some(IncomingFrame::Request(req)) = reader.next_frame().await.unwrap() {
                    let notif = serde_json::json!({
                        "jsonrpc": "2.0",
                        "method": "transfer.progress",
                        "seq": idx + 1,
                        "params": { "transferId": "t1", "state": "transferring" }
                    });
                    write_json_line(&mut write_half, &notif).await.unwrap();
                    let resp = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": { "running": true, "version": "0.1.0", "uptimeSecs": 2, "activeTransfers": 1 }
                    });
                    write_json_line(&mut write_half, &resp).await.unwrap();
                }
                let _ = write_half.shutdown().await;
            }));
        }
        for t in client_tasks {
            t.await.unwrap();
        }
    });

    let mut clients = Vec::new();
    for client_num in 1i64..=2i64 {
        let p = sock_path.clone();
        clients.push(tokio::spawn(async move {
            let mut stream = LocalIpcStream::connect(&p).await.unwrap();
            let req = serde_json::json!({
                "jsonrpc": "2.0",
                "id": client_num,
                "method": "status"
            });
            write_json_line(&mut stream, &req).await.unwrap();
            let mut reader = BufReader::new(stream);
            let line1 = read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES)
                .await
                .unwrap()
                .unwrap();
            let line2 = read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES)
                .await
                .unwrap()
                .unwrap();
            assert!(line1.contains("transfer.progress"));
            assert!(line2.contains("\"running\":true"));
        }));
    }

    for c in clients {
        c.await.unwrap();
    }
    server_task.await.unwrap();
}

#[cfg(feature = "ts-export")]
#[test]
fn ts_rs_generated_file_exists_and_is_non_empty() {
    let dir = TempDir::new().unwrap();
    let out = dir.path().join("ipc.ts");
    let written = export_ts_bindings(&out).unwrap();
    let content = std::fs::read_to_string(&written).unwrap();
    assert_ne!(content.trim(), "");
    assert!(content.contains("export const IPC_PROTOCOL_VERSION = 1"));
    assert!(content.contains("export type Handshake ="));
    assert!(content.contains("export type SendParams ="));
    assert!(content.contains("export type SendResult ="));
    assert!(content.contains("export type DoctorResult ="));
    assert!(content.contains("export type StatusResult ="));
}

#[tokio::test]
async fn notifications_do_not_penalize_and_valid_frames_reset_strikes() {
    let payload = concat!(
        "not-json\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"client.ping\",\"params\":{\"ok\":true}}\n",
        "also-bad\n",
        "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"status\"}\n",
        "bad-1\n",
        "bad-2\n",
    );
    let mut reader = IpcLineReader::new(Cursor::new(payload.as_bytes()));

    assert!(matches!(
        reader.next_frame().await.unwrap().unwrap(),
        IncomingFrame::MalformedStrike { strikes: 1, .. }
    ));
    // Notification resets strikes to 0 and is skipped cleanly; next frame is "also-bad" (strike 1, not 2).
    assert!(matches!(
        reader.next_frame().await.unwrap().unwrap(),
        IncomingFrame::MalformedStrike { strikes: 1, .. }
    ));
    let req = reader.next_frame().await.unwrap().unwrap();
    assert!(matches!(req, IncomingFrame::Request(r) if r.method == "status"));
    assert_eq!(reader.malformed_strikes(), 0);

    // Two more bad lines only reach strike 2 (proving valid request reset counter).
    assert!(matches!(
        reader.next_frame().await.unwrap().unwrap(),
        IncomingFrame::MalformedStrike { strikes: 1, .. }
    ));
    assert!(matches!(
        reader.next_frame().await.unwrap().unwrap(),
        IncomingFrame::MalformedStrike { strikes: 2, .. }
    ));
    assert!(reader.next_frame().await.unwrap().is_none());
}

#[tokio::test]
async fn oversized_line_drains_remainder_so_next_line_is_clean() {
    let payload = b"0123456789abcdefghijklmnopqrstuvwxyz\nok\n";
    let mut reader = BufReader::new(Cursor::new(payload.as_slice()));
    let err = read_bounded_line(&mut reader, 16).await.unwrap_err();
    assert!(matches!(err, IpcError::LineTooLarge { max: 16 }));
    let next = read_bounded_line(&mut reader, 16).await.unwrap().unwrap();
    assert_eq!(next, "ok");
}
