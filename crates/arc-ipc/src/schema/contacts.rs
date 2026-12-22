//! Contacts listing, trust policy, and revocation RPC payloads.

use serde::{Deserialize, Serialize};

/// Contact entry summary returned by `"contacts.list"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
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
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub device_count: u64,
    /// Hex-encoded device endpoint keys.
    pub device_endpoints: Vec<String>,
}

/// Result returned by `"contacts.list"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ContactsListResult {
    /// All active paired contacts.
    pub contacts: Vec<ContactSummary>,
}

/// Parameters for `"contacts.trust"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ContactTrustParams {
    /// Contact handle (`@name-4HEX`) or 64-char hex fingerprint.
    pub target: String,
    /// Trust mode (`"ask"`, `"auto-accept"`, `"block"`).
    pub mode: String,
    /// Optional byte limit for `"auto-accept"` (`H12`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional, type = "number"))]
    pub max_bytes: Option<u64>,
    /// Optional destination folder override for `"auto-accept"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub dest_dir: Option<String>,
    /// Optional extension allow-list for `"auto-accept"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub allowed_extensions: Option<Vec<String>>,
    /// Optional flag toggling quarantine bypass (`C19`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub fully_trusted: Option<bool>,
}

/// Parameters for `"contacts.revoke"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ContactRevokeParams {
    /// Contact handle (`@name-4HEX`) or 64-char hex fingerprint.
    pub target: String,
    /// Optional single 64-char hex device key to revoke (`G14`); omits to revoke whole identity (`G10`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub device_pub: Option<String>,
}

/// Result returned by `"contacts.revoke"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct ContactRevokeResult {
    /// `true` if a matching contact or device was revoked.
    pub revoked: bool,
    /// Number of active transfers/offers aborted (`F05`).
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub aborted_transfers: u64,
}
