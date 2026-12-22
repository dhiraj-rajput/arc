//! Transfer request, control, and event payloads.

use serde::{Deserialize, Serialize};

/// Parameters for the `"send"` RPC method.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct SendParams {
    /// Local file or directory paths to share.
    pub paths: Vec<String>,
    /// Optional target peer identifier (ticket mode if omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub to: Option<String>,
    /// Optional short note attached to the offer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub note: Option<String>,
    /// Restrict discovery and transport to LAN only (`--lan-only`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub lan_only: Option<bool>,
    /// Require relay-only mode (`--force-relay`, `E21`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub force_relay: Option<bool>,
    /// Optional custom relay URL hint requested by client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub relay_url: Option<String>,
    /// Require explicit sender authorization before peer download starts (`--approve`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub approve: Option<bool>,
    /// Optional upload bandwidth cap in bytes per second (`0` = unlimited).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional, type = "number"))]
    pub limit_rate_bps: Option<u64>,
}

/// Outcome state of a `"send"` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct SendResult {
    /// Transfer identifier.
    pub transfer_id: String,
    /// Encoded `arc1_<hex>` share ticket when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub ticket: Option<String>,
    /// Current state of the send operation.
    pub state: SendState,
}

/// Parameters for the `"get"` RPC method.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct GetParams {
    /// Share ticket (`arc1_<hex>`).
    pub ticket: String,
    /// Optional destination directory override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub out_dir: Option<String>,
    /// Restrict fetch to LAN only (`--lan-only`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub lan_only: Option<bool>,
    /// Require relay-only fetch (`--force-relay`, `E21`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub force_relay: Option<bool>,
    /// Optional custom relay URL hint requested by client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub relay_url: Option<String>,
    /// Require explicit sender authorization before peer download starts (`--approve`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub approve: Option<bool>,
    /// Optional download bandwidth cap in bytes per second (`0` = unlimited).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional, type = "number"))]
    pub limit_rate_bps: Option<u64>,
}

/// Result returned by the `"get"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct GetResult {
    /// Transfer identifier.
    pub transfer_id: String,
    /// Resolved output directory path.
    pub out_dir: String,
    /// Number of files received.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub files_received: u64,
    /// Total bytes received and verified.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub bytes_received: u64,
    /// Bytes satisfied locally via content-addressed deduplication (`D18`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional, type = "number"))]
    pub dedup_bytes: Option<u64>,
}

/// Parameters for the `"recv"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct RecvParams {
    /// Optional destination directory override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub out_dir: Option<String>,
    /// Whether to auto-accept matching incoming offers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub auto: Option<bool>,
}

/// Result returned by the `"recv"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct RecvResult {
    /// Whether the receive loop remains active.
    pub active: bool,
    /// Total transfers completed during the receive session.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub transfers_completed: u64,
}

/// Progress notification payload emitted under `"transfer.progress"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct TransferProgressEvent {
    /// Transfer identifier.
    pub transfer_id: String,
    /// Current transfer state label.
    pub state: String,
    /// Bytes transferred so far.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub bytes_transferred: u64,
    /// Total expected bytes.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub total_bytes: u64,
    /// Completed files count.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub files_done: u64,
    /// Total files count.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub files_total: u64,
    /// Active transport route (e.g., `"direct"` or `"relay"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub route: Option<String>,
    /// Peer round-trip time in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub rtt_ms: Option<u32>,
    /// Smoothed transfer throughput in bytes per second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional, type = "number"))]
    pub throughput_bytes_per_sec: Option<u64>,
    /// Estimated remaining seconds (`None` when stalled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional, type = "number"))]
    pub eta_secs: Option<u64>,
    /// Whether transfer progress is currently stalled (rate == 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub stalled: Option<bool>,
    /// Number of verified chunks so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional, type = "number"))]
    pub chunks_verified: Option<u64>,
}

/// Parameters for `"pause"` and `"resume"` RPC methods.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct TransferControlParams {
    /// Transfer identifier to pause or resume.
    pub transfer_id: String,
}

/// Result returned by `"pause"` and `"resume"` RPC methods.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct TransferControlResult {
    /// Transfer identifier.
    pub transfer_id: String,
    /// Updated transfer state label.
    pub state: String,
}

/// Route-change notification payload emitted under `"route.changed"` (Phase 3 telemetry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct RouteChangedEvent {
    /// Associated transfer identifier when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub transfer_id: Option<String>,
    /// Remote peer endpoint identifier (hex).
    pub peer_id: String,
    /// Previous route label, if previously observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub from_route: Option<String>,
    /// New active route label (`"direct · LAN"`, `"direct · internet"`, or `"relay"`).
    pub to_route: String,
    /// Measured RTT in milliseconds on the new path, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub rtt_ms: Option<u32>,
    /// `true` when transitioning from `"relay"` to a direct path.
    pub upgraded: bool,
}

/// Completion notification payload emitted under `"transfer.done"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct TransferDoneEvent {
    /// Transfer identifier.
    pub transfer_id: String,
    /// `true` when verified and completed cleanly.
    pub ok: bool,
    /// Files transferred.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub files_transferred: u64,
    /// Bytes transferred.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub bytes_transferred: u64,
    /// Optional sanitized failure reason when `ok == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub error: Option<String>,
}

/// One pending sender-approval gate created with `arc send --approve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ApprovalItem {
    /// Transfer identifier (`32`-char hex prefix of the root hash).
    pub transfer_id: String,
    /// Full `64`-char hex BLAKE3 root hash.
    pub root_hash: String,
    /// Remote peer endpoint IDs currently awaiting authorization.
    pub waiting_peers: Vec<String>,
}

/// Result returned by `"approvals.list"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ApprovalsListResult {
    /// Shares currently gated behind sender approval.
    pub approvals: Vec<ApprovalItem>,
}

/// Parameters for `"approvals.respond"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ApprovalRespondParams {
    /// Transfer ID (`32`-char hex) or full `64`-char root hash.
    pub transfer_id: String,
    /// `true` to permit download, `false` to deny it.
    pub allow: bool,
}

/// Result returned by `"approvals.respond"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ApprovalRespondResult {
    /// Resolved transfer identifier.
    pub transfer_id: String,
    /// Whether the download was permitted.
    pub allowed: bool,
}
