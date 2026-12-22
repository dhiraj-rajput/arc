//! Transfer history query and result payloads.

use serde::{Deserialize, Serialize};

/// Parameters for the `"history"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct HistoryParams {
    /// Maximum number of history entries to return.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub limit: Option<u32>,
}

/// Single transfer entry returned by `"history"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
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
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub files: u64,
    /// Total payload size in bytes.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub total_bytes: u64,
    /// Destination path on disk.
    pub dest_path: String,
    /// Completion timestamp in Unix seconds.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub completed_at_unix: u64,
    /// Terminal status label (`"completed"`, `"failed"`, `"cancelled"`).
    pub status: String,
}

/// Result returned by the `"history"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct HistoryResult {
    /// Transfer history entries ordered newest-first.
    pub entries: Vec<HistoryEntry>,
}
