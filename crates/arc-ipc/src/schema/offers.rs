//! Inbound offer queue, state-change events, and accept/decline RPC payloads.

use serde::{Deserialize, Serialize};

/// Summary of an inbound offer returned by `"offers.list"` or `"offer.received"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct OfferItem {
    /// Hex-encoded 16-byte offer identifier.
    pub offer_id: String,
    /// Sender label (`@handle` or short endpoint hex).
    pub from_label: String,
    /// Sender 64-char hex endpoint ID.
    pub from_endpoint: String,
    /// Number of files in offer.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub file_count: u64,
    /// Total bytes across offered files.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub total_bytes: u64,
    /// Up to 5 sanitized preview file names.
    pub top_names: Vec<String>,
    /// Optional sanitized sender note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub note: Option<String>,
    /// Lifecycle state label (`"pending"`, `"queued"`, etc.).
    pub state: String,
    /// Expiration timestamp (Unix seconds).
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub expires_at_unix: u64,
}

/// Notification payload emitted under `"offer.changed"` when an offer moves to a new state,
/// whichever side sent it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct OfferChangedEvent {
    /// Hex-encoded 16-byte offer identifier, also the transfer identifier.
    pub offer_id: String,
    /// New lifecycle state label.
    pub state: String,
    /// Sanitized reason, when the state carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub reason: Option<String>,
}

/// Result returned by `"offers.list"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct OffersListResult {
    /// Active pending inbound offers.
    pub offers: Vec<OfferItem>,
}

/// Parameters for `"offers.accept"` and `"offers.decline"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct OfferRespondParams {
    /// Hex-encoded 16-byte offer ID.
    pub offer_id: String,
    /// Optional destination folder override (for accept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub out_dir: Option<String>,
    /// Optional subset of manifest file indices (for accept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub selection: Option<Vec<usize>>,
    /// Optional human reason (for decline).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub reason: Option<String>,
}
