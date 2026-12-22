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
