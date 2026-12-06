//! Transfer, status, doctor, verify, history and event payloads.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Parameters for the `"send"` RPC method.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct SendParams {
    /// Local file or directory paths to share.
    pub paths: Vec<String>,
    /// Optional target peer identifier (ticket mode if omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub to: Option<String>,
    /// Optional short note attached to the offer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
    /// Restrict discovery and transport to LAN only (`--lan-only`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lan_only: Option<bool>,
    /// Require relay-only mode (`--force-relay`, `E21`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub force_relay: Option<bool>,
    /// Optional custom relay URL hint requested by client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub relay_url: Option<String>,
    /// Require explicit sender authorization before peer download starts (`--approve`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approve: Option<bool>,
}

/// Outcome state of a `"send"` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "ipc.ts")]
pub enum SendState {
    /// Transfer completed synchronously.
    Completed,
    /// Ticket generated or offer queued/delivered.
    Queued,
    /// Offer declined by peer.
    Declined,
    /// Peer offline; the offer is saved and delivery will be retried.
    Deferred,
}

/// Result returned by the `"send"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct SendResult {
    /// Transfer identifier.
    pub transfer_id: String,
    /// Encoded `arc1_<hex>` share ticket when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ticket: Option<String>,
    /// Current state of the send operation.
    pub state: SendState,
}

/// Parameters for the `"get"` RPC method.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct GetParams {
    /// Share ticket (`arc1_<hex>`).
    pub ticket: String,
    /// Optional destination directory override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub out_dir: Option<String>,
    /// Restrict fetch to LAN only (`--lan-only`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lan_only: Option<bool>,
    /// Require relay-only fetch (`--force-relay`, `E21`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub force_relay: Option<bool>,
    /// Optional custom relay URL hint requested by client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub relay_url: Option<String>,
    /// Require explicit sender authorization before peer download starts (`--approve`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approve: Option<bool>,
}

/// Result returned by the `"get"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct GetResult {
    /// Transfer identifier.
    pub transfer_id: String,
    /// Resolved output directory path.
    pub out_dir: String,
    /// Number of files received.
    #[ts(type = "number")]
    pub files_received: u64,
    /// Total bytes received and verified.
    #[ts(type = "number")]
    pub bytes_received: u64,
}

/// Parameters for the `"recv"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct RecvParams {
    /// Optional destination directory override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub out_dir: Option<String>,
    /// Whether to auto-accept matching incoming offers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auto: Option<bool>,
}

/// Result returned by the `"recv"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct RecvResult {
    /// Whether the receive loop remains active.
    pub active: bool,
    /// Total transfers completed during the receive session.
    #[ts(type = "number")]
    pub transfers_completed: u64,
}

/// Status badge for a single `doctor` diagnostic check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "ipc.ts")]
pub enum DoctorCheckStatus {
    /// Check passed.
    Ok,
    /// Non-fatal warning.
    Warn,
    /// Check failed.
    Fail,
}

/// Single diagnostic check returned by `"doctor"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct DoctorCheck {
    /// Check identifier.
    pub name: String,
    /// Outcome status.
    pub status: DoctorCheckStatus,
    /// Sanitized detail string.
    pub detail: String,
}

/// Optional parameters for the `"doctor"` RPC method.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct DoctorParams {
    /// Optional test peer endpoint ID (`64`-char hex) for factual path probing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub peer: Option<String>,
    /// Whether to probe configured/home relay reachability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub probe_relay: Option<bool>,
}

/// Result returned by the `"doctor"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct DoctorResult {
    /// Overall health summary (`true` if no check has status `fail`).
    pub ok: bool,
    /// Individual diagnostic checks.
    pub checks: Vec<DoctorCheck>,
}

/// Result returned by the `"status"` RPC method.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct StatusResult {
    /// Whether the daemon is currently running.
    pub running: bool,
    /// Daemon process ID if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pid: Option<u32>,
    /// Running daemon version.
    pub version: String,
    /// Daemon uptime in seconds.
    #[ts(type = "number")]
    pub uptime_secs: u64,
    /// Count of currently active transfers.
    pub active_transfers: u32,
    /// Active transport mode (`"hybrid"`, `"lan-only"`, or `"force-relay"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub network_mode: Option<String>,
}

/// Result returned by `"shutdown"` / `"stop"` RPC methods.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct ShutdownResult {
    /// `true` once shutdown has been initiated.
    pub stopping: bool,
}

/// Progress notification payload emitted under `"transfer.progress"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct TransferProgressEvent {
    /// Transfer identifier.
    pub transfer_id: String,
    /// Current transfer state label.
    pub state: String,
    /// Bytes transferred so far.
    #[ts(type = "number")]
    pub bytes_transferred: u64,
    /// Total expected bytes.
    #[ts(type = "number")]
    pub total_bytes: u64,
    /// Completed files count.
    #[ts(type = "number")]
    pub files_done: u64,
    /// Total files count.
    #[ts(type = "number")]
    pub files_total: u64,
    /// Active transport route (e.g., `"direct"` or `"relay"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub route: Option<String>,
    /// Peer round-trip time in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rtt_ms: Option<u32>,
    /// Smoothed transfer throughput in bytes per second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub throughput_bytes_per_sec: Option<u64>,
    /// Estimated remaining seconds (`None` when stalled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub eta_secs: Option<u64>,
    /// Whether transfer progress is currently stalled (rate == 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stalled: Option<bool>,
    /// Number of verified chunks so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub chunks_verified: Option<u64>,
}

/// Parameters for the `"verify"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct VerifyParams {
    /// File path to verify against transfer history.
    pub path: String,
}

/// Result returned by the `"verify"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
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
    #[ts(type = "number")]
    pub bytes: u64,
    /// Human-readable verification summary.
    pub message: String,
}

/// Parameters for the `"history"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct HistoryParams {
    /// Maximum number of history entries to return.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// Single transfer entry returned by `"history"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct HistoryEntry {
    /// Unique transfer identifier.
    pub transfer_id: String,
    /// Transfer direction (`"send"`, `"get"`, or `"recv"`).
    pub direction: String,
    /// Peer endpoint ID or share ticket reference.
    pub peer_or_ticket: String,
    /// Expected BLAKE3 root hash in hex.
    pub root_hash: String,
    /// Number of files included in the transfer.
    #[ts(type = "number")]
    pub files: u64,
    /// Total payload size in bytes.
    #[ts(type = "number")]
    pub total_bytes: u64,
    /// Destination path on disk.
    pub dest_path: String,
    /// Completion timestamp in Unix seconds.
    #[ts(type = "number")]
    pub completed_at_unix: u64,
    /// Terminal status label (`"completed"`, `"failed"`, `"cancelled"`).
    pub status: String,
}

/// Result returned by the `"history"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct HistoryResult {
    /// Transfer history entries ordered newest-first.
    pub entries: Vec<HistoryEntry>,
}

/// Parameters for `"pause"` and `"resume"` RPC methods.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct TransferControlParams {
    /// Transfer identifier to pause or resume.
    pub transfer_id: String,
}

/// Result returned by `"pause"` and `"resume"` RPC methods.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct TransferControlResult {
    /// Transfer identifier.
    pub transfer_id: String,
    /// Updated transfer state label.
    pub state: String,
}

/// Route-change notification payload emitted under `"route.changed"` (Phase 3 telemetry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct RouteChangedEvent {
    /// Associated transfer identifier when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transfer_id: Option<String>,
    /// Remote peer endpoint identifier (hex).
    pub peer_id: String,
    /// Previous route label, if previously observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from_route: Option<String>,
    /// New active route label (`"direct · LAN"`, `"direct · internet"`, or `"relay"`).
    pub to_route: String,
    /// Measured RTT in milliseconds on the new path, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rtt_ms: Option<u32>,
    /// `true` when transitioning from `"relay"` to a direct path.
    pub upgraded: bool,
}

/// Completion notification payload emitted under `"transfer.done"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct TransferDoneEvent {
    /// Transfer identifier.
    pub transfer_id: String,
    /// `true` when verified and completed cleanly.
    pub ok: bool,
    /// Files transferred.
    #[ts(type = "number")]
    pub files_transferred: u64,
    /// Bytes transferred.
    #[ts(type = "number")]
    pub bytes_transferred: u64,
    /// Optional sanitized failure reason when `ok == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}
