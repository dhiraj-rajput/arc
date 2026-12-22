//! Core notification types, error variants, payload constructors, and channel trait.

use std::future::Future;
use std::pin::Pin;

use arc_safety::sanitize_display;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Boxed future helper for object-safe async [`Notifier`] adapters.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Errors returned by notification delivery adapters.
#[derive(Debug, Error)]
pub enum NotifyError {
    /// Host notification daemon / D-Bus session is unavailable (`H03`).
    #[error("desktop notification service unavailable: {0}")]
    Unavailable(String),

    /// OS Focus Mode / Do-Not-Disturb or permission policy suppressed the alert (`H04`–`H05`).
    #[error("notification suppressed by OS policy: {0}")]
    Suppressed(String),

    /// Push webhook transport failed after bounded retries (`H17`).
    #[error("push hook failed: {0}")]
    PushFailed(String),

    /// Invalid configuration (e.g., unsafe URL scheme or header injection).
    #[error("invalid notification configuration: {0}")]
    InvalidConfig(String),
}

/// Capabilities reported by a notification channel (`H06`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChannelCapability {
    /// Whether the backend supports inline Accept/Decline action buttons.
    pub supports_buttons: bool,
    /// Whether the backend is currently reachable on this session.
    pub available: bool,
}

/// Sanitized notification payload ready for desktop, terminal, or push delivery (`H10`–`H11`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotificationPayload {
    /// Incoming peer transfer offer awaiting accept/decline (`H07`, `H10`–`H11`).
    IncomingOffer {
        /// Unique 128-bit offer identifier.
        offer_id: [u8; 16],
        /// Sanitized sender display name + fingerprint label.
        sender_label: String,
        /// Number of files included in the offer.
        file_count: u64,
        /// Total bytes across offered files.
        total_bytes: u64,
        /// Sanitized preview file names (max 5).
        top_names: Vec<String>,
        /// Optional sanitized note.
        note: Option<String>,
    },
    /// Transfer finished and verified cleanly.
    TransferComplete {
        /// Transfer identifier string.
        transfer_id: String,
        /// Sanitized display title.
        title: String,
        /// Destination folder path.
        dest_dir: String,
    },
    /// Transfer failed with an actionable error.
    TransferFailed {
        /// Transfer identifier string.
        transfer_id: String,
        /// Sanitized failure reason.
        reason: String,
    },
    /// Trusted contact attached a brand-new verified device (`G08`) or renamed (`G07`).
    SecurityAlert {
        /// Sanitized alert summary.
        summary: String,
    },
}

impl NotificationPayload {
    /// Constructs a sanitized [`NotificationPayload::IncomingOffer`] (`H10`–`H11`).
    #[must_use]
    pub fn incoming_offer(
        offer_id: [u8; 16],
        sender_label: &str,
        file_count: u64,
        total_bytes: u64,
        top_names: &[String],
        note: Option<&str>,
    ) -> Self {
        Self::IncomingOffer {
            offer_id,
            sender_label: sanitize_display(sender_label, 64),
            file_count,
            total_bytes,
            top_names: top_names
                .iter()
                .take(5)
                .map(|n| sanitize_display(n, 64))
                .collect(),
            note: note.map(|n| sanitize_display(n, 128)),
        }
    }

    /// Constructs a sanitized [`NotificationPayload::TransferComplete`] payload (`H10`–`H11`).
    #[must_use]
    pub fn transfer_complete(transfer_id: &str, title: &str, dest_dir: &str) -> Self {
        Self::TransferComplete {
            transfer_id: sanitize_display(transfer_id, 64),
            title: sanitize_display(title, 64),
            dest_dir: sanitize_display(dest_dir, 256),
        }
    }

    /// Constructs a sanitized [`NotificationPayload::TransferFailed`] payload (`H10`–`H11`).
    #[must_use]
    pub fn transfer_failed(transfer_id: &str, reason: &str) -> Self {
        Self::TransferFailed {
            transfer_id: sanitize_display(transfer_id, 64),
            reason: sanitize_display(reason, 128),
        }
    }

    /// Constructs a sanitized [`NotificationPayload::SecurityAlert`] payload (`H10`–`H11`).
    #[must_use]
    pub fn security_alert(summary: &str) -> Self {
        Self::SecurityAlert {
            summary: sanitize_display(summary, 160),
        }
    }
}

/// User action originating from a notification surface (`H07`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationAction {
    /// Clicking a banner or non-button alert ALWAYS opens offer details (`H07`), never auto-accepts.
    OpenDetails {
        /// Target offer identifier.
        offer_id: [u8; 16],
    },
    /// Explicit "Accept" button click.
    Accept {
        /// Target offer identifier.
        offer_id: [u8; 16],
    },
    /// Explicit "Decline" button click.
    Decline {
        /// Target offer identifier.
        offer_id: [u8; 16],
    },
    /// Notification dismissed without answering.
    Dismissed {
        /// Target offer identifier.
        offer_id: [u8; 16],
    },
}

/// Maps raw banner click or button identifier to a safe [`NotificationAction`] (`H07`).
#[must_use]
pub fn interpret_click_action(offer_id: [u8; 16], raw_action: Option<&str>) -> NotificationAction {
    match raw_action {
        Some("accept") => NotificationAction::Accept { offer_id },
        Some("decline") => NotificationAction::Decline { offer_id },
        Some("dismiss") => NotificationAction::Dismissed { offer_id },
        // Rule H07: clicking a plain banner ("default" or None or unknown) ONLY opens details.
        _ => NotificationAction::OpenDetails { offer_id },
    }
}

/// Opaque handle returned when a notification channel displays an alert so it can be dismissed (`F02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveredAlert {
    /// Channel identifier.
    pub channel_id: String,
    /// Channel-local alert ID used for dismissal.
    pub external_id: String,
    /// Whether the channel actually supported inline action buttons (`H06`).
    pub buttons_shown: bool,
}

/// Asynchronous notification channel implementation.
pub trait Notifier: Send + Sync {
    /// Unique identifier for this channel (e.g., `"desktop"`, `"bell"`, `"push"`).
    fn id(&self) -> &'static str;

    /// Reports current backend capabilities (`H06`).
    fn capabilities(&self) -> BoxFuture<'_, ChannelCapability>;

    /// Dispatches a sanitized notification payload.
    fn notify(
        &self,
        payload: &NotificationPayload,
    ) -> BoxFuture<'_, Result<DeliveredAlert, NotifyError>>;

    /// Dismisses a previously posted notification when answered elsewhere (`F02`).
    fn dismiss(&self, _external_id: &str) -> BoxFuture<'_, Result<(), NotifyError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Result of dispatching one alert across all registered channels.
#[derive(Debug, Clone, Default)]
pub struct DispatchReport {
    /// Alerts successfully displayed (available for cancellation on first answer).
    pub delivered: Vec<DeliveredAlert>,
    /// Non-fatal per-channel fallback or unavailability notes.
    pub degraded: Vec<String>,
}
