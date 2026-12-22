//! Types for the transfer list, offer manifest, daemon settings, pairing and presence RPCs
//! that the interactive client needs.

use serde::{Deserialize, Serialize};

/// One transfer the daemon is tracking, returned by `"transfers.list"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct TransferListItem {
    /// Transfer identifier, the same one progress events carry.
    pub transfer_id: String,
    /// `"queued"`, `"transferring"`, `"paused"`, `"verifying"`, `"complete"`, `"cancelled"` or `"failed"`.
    pub state: String,
    /// `"in"` for a download, `"out"` for content served to a peer.
    pub direction: String,
    /// Peer endpoint ID (64 hex characters) when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub peer: Option<String>,
    /// Route label such as `"direct · LAN"` or `"relay"`, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub route: Option<String>,
    /// Bytes moved so far.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub bytes_transferred: u64,
    /// Expected payload size.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub total_bytes: u64,
    /// Smoothed throughput in bytes per second.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub throughput_bps: u64,
    /// Estimated seconds remaining; absent when stalled or unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional, type = "number"))]
    pub eta_secs: Option<u64>,
    /// `true` when bytes remain but nothing is arriving.
    pub stalled: bool,
}

/// Result returned by `"transfers.list"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct TransfersListResult {
    /// Tracked transfers, active ones first.
    pub transfers: Vec<TransferListItem>,
}

/// Parameters for `"offers.manifest"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct OfferManifestParams {
    /// Hex-encoded 16-byte offer ID.
    pub offer_id: String,
}

/// Result returned by `"offers.manifest"`: what an offer contains, for choosing a selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct OfferManifestResult {
    /// Hex-encoded 16-byte offer ID.
    pub offer_id: String,
    /// Sender label (`@handle` or short endpoint hex).
    pub from_label: String,
    /// Lifecycle state label.
    pub state: String,
    /// Number of files offered.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub file_count: u64,
    /// Total bytes across the offered files.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub total_bytes: u64,
    /// Sanitized names the sender listed. An offer carries at most a handful of names, so this
    /// is the whole list only when `namesComplete` is `true`; indices in an accept `selection`
    /// refer to the full list in the sender's order.
    pub names: Vec<String>,
    /// `true` when `names` lists every file.
    pub names_complete: bool,
    /// Optional sanitized sender note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub note: Option<String>,
    /// Expiration timestamp (Unix seconds).
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub expires_at_unix: u64,
}

/// Parameters for `"config.get"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ConfigGetParams {
    /// Setting name: 1 to 64 characters from `a-z 0-9 . _ -`.
    pub key: String,
}

/// Result returned by `"config.get"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ConfigGetResult {
    /// Setting name.
    pub key: String,
    /// Stored version; `0` when the setting has never been written.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub version: u64,
    /// JSON text of the stored value; absent when never written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub value: Option<String>,
}

/// Parameters for `"config.set"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ConfigSetParams {
    /// Setting name: 1 to 64 characters from `a-z 0-9 . _ -`.
    pub key: String,
    /// New value as JSON text (at most 8 KiB).
    pub value: String,
    /// Version the caller last read (`0` for a new setting). The write is refused when the
    /// stored version differs, so two clients cannot overwrite each other unseen.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub expected_version: u64,
}

/// Result returned by `"config.set"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ConfigSetResult {
    /// Setting name.
    pub key: String,
    /// Version now stored.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub version: u64,
}

/// Parameters for `"contacts.presence"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ContactsPresenceParams {
    /// Seconds to wait for each contact before calling it offline (1 to 30, default 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub timeout_secs: Option<u32>,
}

/// Whether one contact answered a connection attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ContactPresence {
    /// Contact handle (`@name-4HEX`).
    pub handle: String,
    /// Full 64-char hex identity fingerprint.
    pub fingerprint: String,
    /// `"online"` when a device answered, otherwise `"offline"`.
    pub presence: String,
    /// Route to the device that answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub route: Option<String>,
    /// Round-trip time to that device in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub rtt_ms: Option<u32>,
}

/// Result returned by `"contacts.presence"`. Each change since the previous check is also sent
/// as a `"contact.presence"` notification carrying a [`ContactPresence`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ContactsPresenceResult {
    /// One entry per paired contact.
    pub contacts: Vec<ContactPresence>,
}

/// `"pair.changed"` notification: a pairing this daemon takes part in moved to a new stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct PairChangedEvent {
    /// `"host"` when this daemon shows the code, `"joiner"` when it entered one.
    pub role: String,
    /// `"waiting"`, `"awaiting_peer"`, `"awaiting_sas"`, `"paired"`, `"aborted"` or `"idle"`.
    pub status: String,
    /// Session identifier, once there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub session_id: Option<String>,
    /// Handle of the other device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub peer_handle: Option<String>,
    /// Identity fingerprint of the other device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub peer_fingerprint: Option<String>,
    /// Security words both screens must show while `status` is `"awaiting_sas"`.
    pub sas_words: Vec<String>,
}
