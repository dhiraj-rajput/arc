//! Identity, pairing, contacts and offers payloads.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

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
    /// Save the contact as soon as the other side confirms, without comparing the words here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auto_confirm_sas: Option<bool>,
}

/// Result returned by `"pair.status"`: progress of the code issued by `"pair.start"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct PairStatusResult {
    /// `"idle"`, `"waiting"`, `"awaiting_peer"`, `"awaiting_sas"` or `"paired"`.
    pub status: String,
    /// Session to pass to `"pair.confirm"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    /// Handle of the joining peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub peer_handle: Option<String>,
    /// Identity fingerprint of the joining peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub peer_fingerprint: Option<String>,
    /// Security words that must match the joining device.
    pub sas_words: Vec<String>,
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

/// Notification payload emitted under `"offer.changed"` when an offer moves to a new state,
/// whichever side sent it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "ipc.ts")]
pub struct OfferChangedEvent {
    /// Hex-encoded 16-byte offer identifier, also the transfer identifier.
    pub offer_id: String,
    /// New lifecycle state label.
    pub state: String,
    /// Sanitized reason, when the state carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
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
