//! Push webhook configuration and privacy-redacting JSON body builder (`H18`).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::NotificationPayload;

/// Configuration for opt-in webhook/ntfy push wake-up alerts (§6.2, `H17`–`H18`).
#[derive(Clone, Serialize, Deserialize)]
pub struct PushHookConfig {
    /// Target HTTP webhook URL (`http://host[:port]/path`).
    pub endpoint_url: String,
    /// Optional Bearer authorization token (redacted from `Debug`).
    pub auth_token: Option<String>,
    /// Privacy guard (`H18`): when `false` (default), NEVER transmits filenames or sender notes.
    pub include_filenames: bool,
    /// Maximum attempts on transient errors before failing without blocking (`H17`).
    pub max_retries: u8,
    /// Timeout per attempt in milliseconds.
    pub timeout_ms: u64,
}

impl fmt::Debug for PushHookConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushHookConfig")
            .field("endpoint_url", &self.endpoint_url)
            .field(
                "auth_token",
                &self.auth_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("include_filenames", &self.include_filenames)
            .field("max_retries", &self.max_retries)
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

impl Default for PushHookConfig {
    fn default() -> Self {
        Self {
            endpoint_url: String::new(),
            auth_token: None,
            include_filenames: false,
            max_retries: 3,
            timeout_ms: 2_000,
        }
    }
}

/// Sanitized JSON webhook body enforcing privacy rule `H18`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushBody {
    /// Event kind (`"offer"`, `"complete"`, `"failed"`, `"security"`).
    pub event: &'static str,
    /// Sender handle/label or transfer identifier (always sanitized).
    pub subject: String,
    /// Aggregate file count and size summary (omits exact names unless `include_filenames`).
    pub summary: String,
    /// Optional preview file names populated ONLY when `config.include_filenames == true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filenames: Option<Vec<String>>,
}

/// Builds a privacy-respecting [`PushBody`] (`H18`).
#[must_use]
pub fn build_push_body(payload: &NotificationPayload, config: &PushHookConfig) -> PushBody {
    match payload {
        NotificationPayload::IncomingOffer {
            sender_label,
            file_count,
            total_bytes,
            top_names,
            ..
        } => PushBody {
            event: "offer",
            subject: sender_label.clone(),
            summary: format!("{file_count} file(s), {total_bytes} B"),
            filenames: config.include_filenames.then(|| top_names.clone()),
        },
        NotificationPayload::TransferComplete { transfer_id, .. } => PushBody {
            event: "complete",
            subject: transfer_id.clone(),
            summary: if config.include_filenames {
                "Transfer complete".to_owned()
            } else {
                "Transfer finished".to_owned()
            },
            filenames: None,
        },
        NotificationPayload::TransferFailed {
            transfer_id,
            reason,
        } => PushBody {
            event: "failed",
            subject: transfer_id.clone(),
            summary: if config.include_filenames {
                reason.clone()
            } else {
                "Transfer failed".to_owned()
            },
            filenames: None,
        },
        NotificationPayload::SecurityAlert { summary } => PushBody {
            event: "security",
            subject: "arc".to_owned(),
            summary: summary.clone(),
            filenames: None,
        },
    }
}
