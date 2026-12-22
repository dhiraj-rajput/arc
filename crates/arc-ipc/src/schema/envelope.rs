//! JSON-RPC 2.0 envelope types, error codes and the handshake.

use serde::{Deserialize, Serialize};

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

/// The receiver declined the offer.
pub const RPC_DECLINED: i32 = 3;
/// The peer could not be reached.
pub const RPC_UNREACHABLE: i32 = 4;
/// Received data failed size or hash verification.
pub const RPC_INTEGRITY: i32 = 5;
/// The transfer was cancelled.
pub const RPC_CANCELLED: i32 = 6;
/// Not enough disk space at the destination.
pub const RPC_DISK_FULL: i32 = 7;
/// The destination cannot be written.
pub const RPC_PERMISSION: i32 = 8;

/// JSON-RPC 2.0 request/response identifier (`string | number`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(untagged)]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub enum JsonRpcId {
    /// String request identifier.
    String(String),
    /// Numeric request identifier.
    Number(#[cfg_attr(feature = "ts-export", ts(type = "number"))] i64),
}

/// JSON-RPC 2.0 request envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct JsonRpcRequest<TParams> {
    /// Must equal `"2.0"`.
    pub jsonrpc: String,
    /// Client-assigned correlation identifier.
    pub id: JsonRpcId,
    /// RPC method name.
    pub method: String,
    /// Optional structured parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub params: Option<TParams>,
}

/// JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct JsonRpcError {
    /// Numeric error code.
    pub code: i32,
    /// Human-readable error message.
    pub message: String,
    /// Optional structured error metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "ts-export",
        ts(
            optional,
            type = "string | number | boolean | null | unknown[] | Record<string, unknown>"
        )
    )]
    pub data: Option<serde_json::Value>,
}

/// JSON-RPC 2.0 success response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct JsonRpcSuccessResponse<TResult> {
    /// Must equal `"2.0"`.
    pub jsonrpc: String,
    /// Correlation identifier matching the request.
    pub id: JsonRpcId,
    /// Method return value.
    pub result: TResult,
}

/// JSON-RPC 2.0 error response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(untagged)]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub enum JsonRpcResponse<TResult> {
    /// Success response.
    Success(JsonRpcSuccessResponse<TResult>),
    /// Error response.
    Error(JsonRpcErrorResponse),
}

/// JSON-RPC 2.0 server-to-client notification with optional sequence number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct JsonRpcNotification<TParams> {
    /// Must equal `"2.0"`.
    pub jsonrpc: String,
    /// Notification event method name (e.g., `"transfer.progress"`).
    pub method: String,
    /// Monotonic event cursor for reconnect replay (`I06`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional, type = "number"))]
    pub seq: Option<u64>,
    /// Optional structured event payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub params: Option<TParams>,
}

/// Parameters for the `"handshake"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct HandshakeParams {
    /// Client package semver string.
    pub client_version: String,
    /// Client IPC protocol version (`IPC_PROTOCOL_VERSION`).
    pub protocol_version: u32,
}

/// Result returned by the `"handshake"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct Handshake {
    /// Daemon semver string.
    pub daemon_version: String,
    /// Daemon IPC protocol version (`IPC_PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Advertised daemon capability tokens.
    pub capabilities: Vec<String>,
}
