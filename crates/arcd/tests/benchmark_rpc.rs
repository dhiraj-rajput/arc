#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

mod common;

use arc_ipc::{BenchmarkParams, BenchmarkResult, Handshake, HandshakeParams, IPC_PROTOCOL_VERSION};
use common::{connect_ipc, rpc_ok, start_loopback_daemon};
use tempfile::TempDir;

#[tokio::test]
async fn benchmark_run_rpc_completes_loopback_transfer() {
    let tmp = TempDir::new().unwrap();
    let daemon = start_loopback_daemon(tmp.path(), "bench").await;
    let (mut reader, mut writer) = connect_ipc(&daemon.ipc_path).await;

    let hs_params = serde_json::to_value(HandshakeParams {
        client_version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: IPC_PROTOCOL_VERSION,
    })
    .unwrap();
    let (hs, _): (Handshake, _) =
        rpc_ok(&mut writer, &mut reader, 1, "handshake", Some(hs_params)).await;
    assert!(hs.capabilities.iter().any(|c| c == "benchmark.run"));

    let bench_params = serde_json::to_value(BenchmarkParams {
        workload: Some("large".to_owned()),
        size_mb: Some(2),
        small_count: None,
        runs: Some(1),
        cc: Some("cubic".to_owned()),
    })
    .unwrap();
    let (res, _): (BenchmarkResult, _) = rpc_ok(
        &mut writer,
        &mut reader,
        2,
        "benchmark.run",
        Some(bench_params),
    )
    .await;

    assert_eq!(res.workload, "large");
    assert_eq!(res.cc, "cubic");
    assert_eq!(res.files_per_run, 1);
    assert_eq!(res.bytes_per_run, 2 * 1024 * 1024);
    assert_eq!(res.runs.len(), 1);
    assert!(res.median_transfer_mb_s > 0.0);
    assert!(res.median_e2e_mb_s > 0.0);

    daemon.shutdown().await.unwrap();
}
