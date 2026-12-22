//! Local identity (`whoami`) and pairing RPC payloads.

use serde::{Deserialize, Serialize};

/// Result returned by `"identity.whoami"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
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
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub contact_count: u64,
}

/// Parameters for `"pair.start"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct PairStartParams {
    /// Optional display name override for this pairing session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub display_name: Option<String>,
    /// Save the contact as soon as the other side confirms, without comparing the words here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub auto_confirm_sas: Option<bool>,
}

/// Result returned by `"pair.status"`: progress of the code issued by `"pair.start"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct PairStatusResult {
    /// `"idle"`, `"waiting"`, `"awaiting_peer"`, `"awaiting_sas"` or `"paired"`.
    pub status: String,
    /// Session to pass to `"pair.confirm"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub session_id: Option<String>,
    /// Handle of the joining peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub peer_handle: Option<String>,
    /// Identity fingerprint of the joining peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub peer_fingerprint: Option<String>,
    /// Security words that must match the joining device.
    pub sas_words: Vec<String>,
}

/// Result returned by `"pair.start"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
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
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub expires_at_unix: u64,
}

/// Parameters for `"pair.join"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct PairJoinParams {
    /// One-time pairing code displayed on the peer.
    pub code: String,
    /// Responder's 64-char hex `iroh` endpoint ID.
    pub peer_endpoint_id: String,
    /// Optional `ip:port` hint for immediate loopback/VLAN dial without relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub peer_addr: Option<String>,
    /// Optional immediate SAS decision (`true` = confirm right away; omit to inspect SAS words first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub auto_confirm_sas: Option<bool>,
}

/// Result returned by `"pair.join"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct PairConfirmParams {
    /// Hex-encoded 16-byte session ID returned by `"pair.join"`.
    pub session_id: String,
    /// `true` if SAS words matched, `false` to abort (`G15`).
    pub accept: bool,
}

/// Result returned by `"pair.confirm"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct PairConfirmResult {
    /// `true` if contact was saved; `false` if aborted.
    pub saved: bool,
    /// Saved peer handle when `saved == true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub peer_handle: Option<String>,
}
