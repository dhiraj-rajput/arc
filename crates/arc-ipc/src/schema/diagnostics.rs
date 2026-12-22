//! Doctor, daemon status, shutdown, and file verification payloads.

use serde::{Deserialize, Serialize};

/// Status badge for a single `doctor` diagnostic check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub enum DoctorCheckStatus {
    /// Check passed.
    Ok,
    /// Non-fatal warning.
    Warn,
    /// Check failed.
    Fail,
}

/// Single diagnostic check returned by `"doctor"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct DoctorCheck {
    /// Check identifier.
    pub name: String,
    /// Outcome status.
    pub status: DoctorCheckStatus,
    /// Sanitized detail string.
    pub detail: String,
}

/// Optional parameters for the `"doctor"` RPC method.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct DoctorParams {
    /// Optional test peer endpoint ID (`64`-char hex) for factual path probing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub peer: Option<String>,
    /// Whether to probe configured/home relay reachability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub probe_relay: Option<bool>,
}

/// Result returned by the `"doctor"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct DoctorResult {
    /// Overall health summary (`true` if no check has status `fail`).
    pub ok: bool,
    /// Individual diagnostic checks.
    pub checks: Vec<DoctorCheck>,
}

/// Result returned by the `"status"` RPC method.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct StatusResult {
    /// Whether the daemon is currently running.
    pub running: bool,
    /// Daemon process ID if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub pid: Option<u32>,
    /// Running daemon version.
    pub version: String,
    /// Daemon uptime in seconds.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub uptime_secs: u64,
    /// Count of currently active transfers.
    pub active_transfers: u32,
    /// Active transport mode (`"hybrid"`, `"lan-only"`, or `"force-relay"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub network_mode: Option<String>,
}

/// Result returned by `"shutdown"` / `"stop"` RPC methods.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ShutdownResult {
    /// `true` once shutdown has been initiated.
    pub stopping: bool,
}

/// Parameters for the `"verify"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct VerifyParams {
    /// File path to verify against transfer history.
    pub path: String,
}

/// Result returned by the `"verify"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct VerifyResult {
    /// Verified file path.
    pub path: String,
    /// `true` when the file matches recorded history and BLAKE3 checksum.
    pub ok: bool,
    /// Expected hex-encoded BLAKE3 digest from history.
    pub expected_hash: String,
    /// Actual hex-encoded BLAKE3 digest computed from disk.
    pub actual_hash: String,
    /// File length in bytes.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub bytes: u64,
    /// Human-readable verification summary.
    pub message: String,
}

/// Optional parameters for the `"benchmark.run"` RPC method.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct BenchmarkParams {
    /// Workload preset (`"large"`, `"small"`, or `"mixed"`; default `"large"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub workload: Option<String>,
    /// Payload size in MiB for the `"large"` workload (`1..=256`; default `32`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub size_mb: Option<u32>,
    /// File count for the `"small"` workload (`1..=2000`; default `200`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub small_count: Option<u32>,
    /// Number of benchmark iterations (`1..=10`; default `3`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub runs: Option<u32>,
    /// QUIC congestion controller (`"cubic"` or `"bbr"`; default `"cubic"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub cc: Option<String>,
}

/// Metrics for one completed benchmark iteration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct BenchmarkRunMetrics {
    /// 1-based iteration index.
    pub run_index: u32,
    /// Number of files transferred in this iteration.
    pub files: u32,
    /// Total bytes transferred in this iteration.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub bytes: u64,
    /// Sender staging and hashing duration in milliseconds.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub stage_ms: u64,
    /// Transfer and publish duration in milliseconds.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub transfer_ms: u64,
    /// Total end-to-end duration in milliseconds.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub total_ms: u64,
    /// Transfer throughput in megabytes per second (decimal MB/s).
    pub transfer_mb_s: f64,
    /// End-to-end throughput in megabytes per second (decimal MB/s).
    pub e2e_mb_s: f64,
}

/// Result returned by the `"benchmark.run"` RPC method.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct BenchmarkResult {
    /// Executed workload label (`"large"`, `"small"`, or `"mixed"`).
    pub workload: String,
    /// Congestion controller used (`"cubic"` or `"bbr"`).
    pub cc: String,
    /// Files transferred per run.
    pub files_per_run: u32,
    /// Payload bytes per run.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub bytes_per_run: u64,
    /// Median transfer throughput in MB/s.
    pub median_transfer_mb_s: f64,
    /// 95th-percentile transfer throughput in MB/s.
    pub p95_transfer_mb_s: f64,
    /// Median end-to-end throughput in MB/s.
    pub median_e2e_mb_s: f64,
    /// 95th-percentile end-to-end throughput in MB/s.
    pub p95_e2e_mb_s: f64,
    /// Per-iteration measurements.
    pub runs: Vec<BenchmarkRunMetrics>,
}
