//! JSON-RPC 2.0 schema types matching `packages/arc-share/src/ipc-types.ts` 1:1 with `ts-rs` export.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ts_rs::{Config, TS};

use crate::error::IpcError;

/// IPC protocol version shared between Rust `arc-ipc` and TypeScript `arc-share`.
pub const IPC_PROTOCOL_VERSION: u32 = 1;

/// Required JSON-RPC version tag.
pub const JSONRPC_VERSION: &str = "2.0";

/// JSON-RPC 2.0 Parse Error code.
pub const RPC_PARSE_ERROR: i32 = -32700;
/// JSON-RPC 2.0 Invalid Request code.
pub const RPC_INVALID_REQUEST: i32 = -32600;
/// JSON-RPC 2.0 Method Not Found code.
pub const RPC_METHOD_NOT_FOUND: i32 = -32601;
/// JSON-RPC 2.0 Invalid Params code.
pub const RPC_INVALID_PARAMS: i32 = -32602;
/// JSON-RPC 2.0 Internal Error code.
pub const RPC_INTERNAL_ERROR: i32 = -32603;
/// Arc IPC Version Mismatch error code (`I03`).
pub const RPC_VERSION_MISMATCH: i32 = -32001;

/// JSON-RPC 2.0 request/response identifier (`string | number`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export_to = "ipc.ts")]
pub enum JsonRpcId {
    /// String request identifier.
    String(String),
    /// Numeric request identifier.
    Number(#[ts(type = "number")] i64),
}

/// JSON-RPC 2.0 request envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "ipc.ts")]
pub struct JsonRpcRequest<TParams> {
    /// Must equal `"2.0"`.
    pub jsonrpc: String,
    /// Client-assigned correlation identifier.
    pub id: JsonRpcId,
    /// RPC method name.
    pub method: String,
    /// Optional structured parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub params: Option<TParams>,
}

/// JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "ipc.ts")]
pub struct JsonRpcError {
    /// Numeric error code.
    pub code: i32,
    /// Human-readable error message.
    pub message: String,
    /// Optional structured error metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(
        optional,
        type = "string | number | boolean | null | unknown[] | Record<string, unknown>"
    )]
    pub data: Option<serde_json::Value>,
}

/// JSON-RPC 2.0 success response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "ipc.ts")]
pub struct JsonRpcSuccessResponse<TResult> {
    /// Must equal `"2.0"`.
    pub jsonrpc: String,
    /// Correlation identifier matching the request.
    pub id: JsonRpcId,
    /// Method return value.
    pub result: TResult,
}

/// JSON-RPC 2.0 error response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "ipc.ts")]
pub struct JsonRpcErrorResponse {
    /// Must equal `"2.0"`.
    pub jsonrpc: String,
    /// Request identifier, or `null` when parsing failed before extracting `id`.
    pub id: Option<JsonRpcId>,
    /// Structured error payload.
    pub error: JsonRpcError,
}

impl JsonRpcErrorResponse {
    /// Builds a JSON-RPC 2.0 error response envelope.
    #[must_use]
    pub fn new(
        id: Option<JsonRpcId>,
        code: i32,
        message: impl Into<String>,
        data: Option<serde_json::Value>,
    ) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id,
            error: JsonRpcError {
                code,
                message: message.into(),
                data,
            },
        }
    }
}

/// JSON-RPC 2.0 response union (`success | error`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export_to = "ipc.ts")]
pub enum JsonRpcResponse<TResult> {
    /// Success response.
    Success(JsonRpcSuccessResponse<TResult>),
    /// Error response.
    Error(JsonRpcErrorResponse),
}

/// JSON-RPC 2.0 server-to-client notification with optional sequence number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "ipc.ts")]
pub struct JsonRpcNotification<TParams> {
    /// Must equal `"2.0"`.
    pub jsonrpc: String,
    /// Notification event method name (e.g., `"transfer.progress"`).
    pub method: String,
    /// Monotonic event cursor for reconnect replay (`I06`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub seq: Option<u64>,
    /// Optional structured event payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub params: Option<TParams>,
}

/// Parameters for the `"handshake"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct HandshakeParams {
    /// Client package semver string.
    pub client_version: String,
    /// Client IPC protocol version (`IPC_PROTOCOL_VERSION`).
    pub protocol_version: u32,
}

/// Result returned by the `"handshake"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct Handshake {
    /// Daemon semver string.
    pub daemon_version: String,
    /// Daemon IPC protocol version (`IPC_PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Advertised daemon capability tokens.
    pub capabilities: Vec<String>,
}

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

/// Result returned by `"identity.whoami"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct WhoamiResult {
    /// Full 64-char hex BLAKE3 fingerprint of the long-term identity key.
    pub identity_fingerprint: String,
    /// Short 4-char uppercase hex identity tag (`7F3A`).
    pub short_tag: String,
    /// Formatted display handle (`@name-7F3A`).
    pub handle: String,
    /// Local display name.
    pub display_name: String,
    /// Local machine/device label.
    pub device_name: String,
    /// Active 64-char hex `iroh` endpoint identifier.
    pub endpoint_id: String,
    /// Direct socket addresses bound on the endpoint for local/manual pairing hints.
    pub listen_addrs: Vec<String>,
    /// Number of verified devices associated with known contacts.
    #[ts(type = "number")]
    pub contact_count: u64,
}

/// Parameters for `"pair.start"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct PairStartParams {
    /// Optional display name override for this pairing session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub display_name: Option<String>,
}

/// Result returned by `"pair.start"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct PairStartResult {
    /// 6-digit pairing code (valid for 5 minutes, 5 attempts max).
    pub code: String,
    /// Compact `arc-pair://v1?...` URI suitable for QR encoding.
    pub uri: String,
    /// Responder's 64-char hex `iroh` endpoint ID.
    pub endpoint_id: String,
    /// Responder's bound socket addresses (`ip:port`).
    pub listen_addrs: Vec<String>,
    /// Code expiration timestamp (Unix seconds).
    #[ts(type = "number")]
    pub expires_at_unix: u64,
}

/// Parameters for `"pair.join"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct PairJoinParams {
    /// One-time pairing code displayed on the peer.
    pub code: String,
    /// Responder's 64-char hex `iroh` endpoint ID.
    pub peer_endpoint_id: String,
    /// Optional `ip:port` hint for immediate loopback/VLAN dial without relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub peer_addr: Option<String>,
    /// Optional immediate SAS decision (`true` = confirm right away; omit to inspect SAS words first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auto_confirm_sas: Option<bool>,
}

/// Result returned by `"pair.join"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct PairJoinResult {
    /// Hex-encoded 16-byte pairing session ID.
    pub session_id: String,
    /// Verified peer display handle (`@name-4HEX`).
    pub peer_handle: String,
    /// Peer identity 64-char hex fingerprint.
    pub peer_fingerprint: String,
    /// Four spoken SAS verification words.
    pub sas_words: Vec<String>,
    /// Status: `"awaiting_sas"` or `"paired"`.
    pub status: String,
}

/// Parameters for `"pair.confirm"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct PairConfirmParams {
    /// Hex-encoded 16-byte session ID returned by `"pair.join"`.
    pub session_id: String,
    /// `true` if SAS words matched, `false` to abort (`G15`).
    pub accept: bool,
}

/// Result returned by `"pair.confirm"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct PairConfirmResult {
    /// `true` if contact was saved; `false` if aborted.
    pub saved: bool,
    /// Saved peer handle when `saved == true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub peer_handle: Option<String>,
}

/// Contact entry summary returned by `"contacts.list"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct ContactSummary {
    /// Handle (`@name-4HEX`).
    pub handle: String,
    /// Full 64-char hex identity fingerprint.
    pub fingerprint: String,
    /// Current sanitized display name.
    pub display_name: String,
    /// Previous observed display names (`G07`).
    pub previous_display_names: Vec<String>,
    /// Active trust mode (`"ask"`, `"auto-accept"`, `"drop-box"`, `"block"`).
    pub trust_mode: String,
    /// Whether quarantine marking is skipped (`C19`).
    pub fully_trusted: bool,
    /// Number of signed devices attached to this identity.
    #[ts(type = "number")]
    pub device_count: u64,
    /// Hex-encoded device endpoint keys.
    pub device_endpoints: Vec<String>,
}

/// Result returned by `"contacts.list"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct ContactsListResult {
    /// All active paired contacts.
    pub contacts: Vec<ContactSummary>,
}

/// Parameters for `"contacts.trust"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct ContactTrustParams {
    /// Contact handle (`@name-4HEX`) or 64-char hex fingerprint.
    pub target: String,
    /// Trust mode (`"ask"`, `"auto-accept"`, `"block"`).
    pub mode: String,
    /// Optional byte limit for `"auto-accept"` (`H12`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub max_bytes: Option<u64>,
    /// Optional destination folder override for `"auto-accept"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub dest_dir: Option<String>,
    /// Optional extension allow-list for `"auto-accept"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub allowed_extensions: Option<Vec<String>>,
    /// Optional flag toggling quarantine bypass (`C19`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fully_trusted: Option<bool>,
}

/// Parameters for `"contacts.revoke"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct ContactRevokeParams {
    /// Contact handle (`@name-4HEX`) or 64-char hex fingerprint.
    pub target: String,
    /// Optional single 64-char hex device key to revoke (`G14`); omits to revoke whole identity (`G10`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub device_pub: Option<String>,
}

/// Result returned by `"contacts.revoke"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct ContactRevokeResult {
    /// `true` if a matching contact or device was revoked.
    pub revoked: bool,
    /// Number of active transfers/offers aborted (`F05`).
    #[ts(type = "number")]
    pub aborted_transfers: u64,
}

/// Summary of an inbound offer returned by `"offers.list"` or `"offer.received"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct OfferItem {
    /// Hex-encoded 16-byte offer identifier.
    pub offer_id: String,
    /// Sender label (`@handle` or short endpoint hex).
    pub from_label: String,
    /// Sender 64-char hex endpoint ID.
    pub from_endpoint: String,
    /// Number of files in offer.
    #[ts(type = "number")]
    pub file_count: u64,
    /// Total bytes across offered files.
    #[ts(type = "number")]
    pub total_bytes: u64,
    /// Up to 5 sanitized preview file names.
    pub top_names: Vec<String>,
    /// Optional sanitized sender note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
    /// Lifecycle state label (`"pending"`, `"queued"`, etc.).
    pub state: String,
    /// Expiration timestamp (Unix seconds).
    #[ts(type = "number")]
    pub expires_at_unix: u64,
}

/// Result returned by `"offers.list"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct OffersListResult {
    /// Active pending inbound offers.
    pub offers: Vec<OfferItem>,
}

/// Parameters for `"offers.accept"` and `"offers.decline"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct OfferRespondParams {
    /// Hex-encoded 16-byte offer ID.
    pub offer_id: String,
    /// Optional destination folder override (for accept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub out_dir: Option<String>,
    /// Optional subset of manifest file indices (for accept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub selection: Option<Vec<usize>>,
    /// Optional human reason (for decline).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
}

/// Parameters for `"daemon.install"` and `"daemon.uninstall"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct DaemonServiceParams {
    /// Override config root directory (useful for isolated tests without touching `$HOME`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub config_root: Option<String>,
    /// When `true`, renders service file content without registering via systemctl/launchctl/schtasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub dry_run: Option<bool>,
}

/// Result returned by `"daemon.install"` and `"daemon.uninstall"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct DaemonServiceResult {
    /// `"install"` or `"uninstall"`.
    pub action: String,
    /// Service unit / plist / task definition path.
    pub service_path: String,
    /// `true` when service artifact is currently present.
    pub installed: bool,
    /// Human-readable status detail.
    pub detail: String,
}

/// Parameters for `"events.replay"` (`I06` resume cursor).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct EventsReplayParams {
    /// Return buffered events whose `seq > since_seq` (`0` replays all retained events).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub since_seq: Option<u64>,
}

/// Result returned by `"events.replay"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct EventsReplayResult {
    /// Latest event sequence number emitted by the daemon.
    #[ts(type = "number")]
    pub latest_seq: u64,
    /// Missed notification envelopes.
    #[ts(type = "unknown[]")]
    pub events: Vec<serde_json::Value>,
}

/// Exports all `arc-ipc` TypeScript bindings into `target_file` atomically via a temporary directory.
///
/// Using an isolated temporary export directory inside a single call avoids `ts-rs`'s global
/// in-process `EXPORT_PATHS` overwrite behavior when `cargo nextest` spawns separate test processes.
pub fn export_ts_bindings(target_file: &Path) -> Result<PathBuf, IpcError> {
    let parent = target_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let staging_dir = std::env::temp_dir().join(format!("arc-ipc-ts-export-{pid}-{nanos}"));
    fs::create_dir_all(&staging_dir)?;

    let cfg = Config::new().with_out_dir(&staging_dir);
    let export_result = export_all_types(&cfg);

    let generated_path = staging_dir.join("ipc.ts");
    let content_res = export_result.and_then(|()| {
        fs::read_to_string(&generated_path).map_err(|e| IpcError::TsExport(e.to_string()))
    });
    let _ = fs::remove_dir_all(&staging_dir);
    let mut content = content_res?;

    // Append protocol version constant matching `ipc-types.ts`.
    if !content.contains("export const IPC_PROTOCOL_VERSION") {
        content.push_str("\nexport const IPC_PROTOCOL_VERSION = 1 as const;\n");
    }

    let tmp_target = parent.join(format!(".ipc.ts.tmp.{pid}.{nanos}"));
    fs::write(&tmp_target, content.as_bytes())?;
    fs::rename(&tmp_target, target_file)?;

    Ok(target_file.to_path_buf())
}

fn export_all_types(cfg: &Config) -> Result<(), IpcError> {
    macro_rules! export_one {
        ($ty:ty) => {
            <$ty as TS>::export_all(cfg).map_err(|e| IpcError::TsExport(e.to_string()))?;
        };
    }

    export_one!(JsonRpcId);
    export_one!(JsonRpcRequest<ts_rs::Dummy>);
    export_one!(JsonRpcError);
    export_one!(JsonRpcSuccessResponse<ts_rs::Dummy>);
    export_one!(JsonRpcErrorResponse);
    export_one!(JsonRpcResponse<ts_rs::Dummy>);
    export_one!(JsonRpcNotification<ts_rs::Dummy>);
    export_one!(HandshakeParams);
    export_one!(Handshake);
    export_one!(SendParams);
    export_one!(SendState);
    export_one!(SendResult);
    export_one!(GetParams);
    export_one!(GetResult);
    export_one!(RecvParams);
    export_one!(RecvResult);
    export_one!(DoctorCheckStatus);
    export_one!(DoctorCheck);
    export_one!(DoctorParams);
    export_one!(DoctorResult);
    export_one!(StatusResult);
    export_one!(ShutdownResult);
    export_one!(TransferProgressEvent);
    export_one!(RouteChangedEvent);
    export_one!(TransferDoneEvent);
    export_one!(VerifyParams);
    export_one!(VerifyResult);
    export_one!(HistoryParams);
    export_one!(HistoryEntry);
    export_one!(HistoryResult);
    export_one!(TransferControlParams);
    export_one!(TransferControlResult);
    export_one!(WhoamiResult);
    export_one!(PairStartParams);
    export_one!(PairStartResult);
    export_one!(PairJoinParams);
    export_one!(PairJoinResult);
    export_one!(PairConfirmParams);
    export_one!(PairConfirmResult);
    export_one!(ContactSummary);
    export_one!(ContactsListResult);
    export_one!(ContactTrustParams);
    export_one!(ContactRevokeParams);
    export_one!(ContactRevokeResult);
    export_one!(OfferItem);
    export_one!(OffersListResult);
    export_one!(OfferRespondParams);
    export_one!(DaemonServiceParams);
    export_one!(DaemonServiceResult);
    export_one!(EventsReplayParams);
    export_one!(EventsReplayResult);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn export_ipc_ts_bindings() {
        let out = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packages/arc-share/src/generated/ipc.ts");
        let written = export_ts_bindings(&out).expect("ts-rs export should succeed");
        let text = fs::read_to_string(&written).expect("generated ipc.ts must be readable");
        assert!(text.contains("export type Handshake ="));
        assert!(text.contains("export type SendParams ="));
        assert!(text.contains("export type StatusResult ="));
        assert!(text.contains("export type ShutdownResult ="));
        assert!(text.contains("export type TransferProgressEvent ="));
        assert!(text.contains("export type TransferDoneEvent ="));
        assert!(text.contains("export type VerifyParams ="));
        assert!(text.contains("export type VerifyResult ="));
        assert!(text.contains("export type HistoryParams ="));
        assert!(text.contains("export type HistoryEntry ="));
        assert!(text.contains("export type HistoryResult ="));
        assert!(text.contains("export type DoctorParams ="));
        assert!(text.contains("export type RouteChangedEvent ="));
        assert!(text.contains("export type TransferControlParams ="));
        assert!(text.contains("export type TransferControlResult ="));
        assert!(text.contains("export type WhoamiResult ="));
        assert!(text.contains("export type PairJoinResult ="));
        assert!(text.contains("export type ContactTrustParams ="));
        assert!(text.contains("export type OffersListResult ="));
        assert!(text.contains("export type DaemonServiceResult ="));
        assert!(text.contains("export type EventsReplayResult ="));
    }
}
