//! Error types for `arc-ipc`.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

/// Errors produced by IPC framing, handshake, locking, and local socket/pipe transport.
#[derive(Debug, Error)]
pub enum IpcError {
    /// Underlying OS I/O error.
    #[error("IPC I/O error: {0}")]
    Io(#[from] io::Error),

    /// JSON serialization or deserialization error.
    #[error("IPC JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Incoming or outgoing NDJSON line exceeded `MAX_IPC_LINE_BYTES`.
    #[error("IPC line exceeded {max} byte limit")]
    LineTooLarge {
        /// Maximum allowed line size in bytes.
        max: usize,
    },

    /// JSON-RPC 2.0 envelope was malformed.
    #[error("invalid JSON-RPC 2.0 envelope: {0}")]
    InvalidEnvelope(String),

    /// Peer exceeded the consecutive malformed JSON strike threshold (`I04`).
    #[error("disconnecting peer after {strikes} malformed JSON-RPC lines")]
    TooManyMalformedLines {
        /// Number of malformed lines received.
        strikes: usize,
    },

    /// Client and daemon versions or IPC protocol versions are incompatible (`I03`).
    #[error(
        "IPC version mismatch: client={client_version} (proto v{client_protocol}), daemon={daemon_version} (proto v{daemon_protocol})"
    )]
    VersionMismatch {
        /// Client version string.
        client_version: String,
        /// Daemon version string.
        daemon_version: String,
        /// Client protocol version.
        client_protocol: u32,
        /// Daemon protocol version.
        daemon_protocol: u32,
    },

    /// Another `arcd` instance already holds the lock or is listening on the endpoint (`F06`).
    #[error("daemon already running at {path}")]
    AlreadyRunning {
        /// Lock or IPC endpoint path.
        path: PathBuf,
    },

    /// Filesystem permissions or ownership check failed (`I02`).
    #[error("IPC permission denied: {0}")]
    PermissionDenied(String),

    /// Connected local peer UID did not match current user UID (`I02`).
    #[error("unauthorized local peer uid {peer_uid} (expected {expected_uid})")]
    UnauthorizedPeer {
        /// UID reported by `peer_cred`.
        peer_uid: u32,
        /// Current daemon UID.
        expected_uid: u32,
    },

    /// Failed to construct Windows current-user SID DACL.
    #[error("Windows named pipe ACL error: {0}")]
    WindowsAcl(String),

    /// TypeScript binding generation failed.
    #[error("TS binding export failed: {0}")]
    TsExport(String),

    /// IPC connection closed cleanly.
    #[error("IPC connection closed")]
    Closed,
}
