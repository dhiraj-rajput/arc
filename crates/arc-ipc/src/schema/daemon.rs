//! Daemon service installation and event replay payloads.

use serde::{Deserialize, Serialize};

/// Parameters for `"daemon.install"` and `"daemon.uninstall"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct DaemonServiceParams {
    /// Override config root directory (useful for isolated tests without touching `$HOME`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub config_root: Option<String>,
    /// When `true`, renders service file content without registering via systemctl/launchctl/schtasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    pub dry_run: Option<bool>,
}

/// Result returned by `"daemon.install"` and `"daemon.uninstall"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct EventsReplayParams {
    /// Return buffered events whose `seq > since_seq` (`0` replays all retained events).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional, type = "number"))]
    pub since_seq: Option<u64>,
}

/// Result returned by `"events.replay"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", ts(export_to = "ipc.ts"))]
pub struct EventsReplayResult {
    /// Latest event sequence number emitted by the daemon.
    #[cfg_attr(feature = "ts-export", ts(type = "number"))]
    pub latest_seq: u64,
    /// Missed notification envelopes.
    #[cfg_attr(feature = "ts-export", ts(type = "unknown[]"))]
    pub events: Vec<serde_json::Value>,
}
