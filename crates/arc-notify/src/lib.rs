//! Cross-platform OS notification routing, terminal fallbacks (`H03`–`H07`, `H10`–`H11`),
//! opt-in push webhooks (`H17`–`H18`), and first-answer-wins dismissal (`F02`).
#![forbid(unsafe_code)]

pub mod desktop;
pub mod push;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use arc_safety::sanitize_display;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::Mutex;

pub use desktop::{DesktopNotifier, TerminalBellNotifier};
pub use push::{HttpPushTransport, PushHookConfig, PushHookNotifier, PushTransport};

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

    /// Invalid configuration (e.g., unsafe URL scheme).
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

type ActiveAlerts = Vec<(Arc<dyn Notifier>, String)>;

/// Multi-channel coordinator delivering alerts across enabled channels and dismissing peers on first answer (`F02`).
#[derive(Default)]
pub struct NotificationRouter {
    channels: Vec<Arc<dyn Notifier>>,
    active_by_offer: Mutex<HashMap<[u8; 16], ActiveAlerts>>,
    resolved_offers: Mutex<HashMap<[u8; 16], NotificationAction>>,
}

impl std::fmt::Debug for NotificationRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificationRouter")
            .field("channel_count", &self.channels.len())
            .finish_non_exhaustive()
    }
}

impl NotificationRouter {
    /// Creates an empty router with no registered channels.
    #[must_use]
    pub fn new(channels: Vec<Arc<dyn Notifier>>) -> Self {
        Self {
            channels,
            active_by_offer: Mutex::new(HashMap::new()),
            resolved_offers: Mutex::new(HashMap::new()),
        }
    }

    /// Fans out `payload` to every registered channel concurrently/sequentially without failing when
    /// an individual desktop backend is absent (`H03`–`H05`).
    pub async fn dispatch(&self, payload: &NotificationPayload) -> DispatchReport {
        let offer_id = match payload {
            NotificationPayload::IncomingOffer { offer_id, .. } => Some(*offer_id),
            _ => None,
        };

        let mut report = DispatchReport::default();
        let mut active_entries: Vec<(Arc<dyn Notifier>, String)> = Vec::new();

        for ch in &self.channels {
            match ch.notify(payload).await {
                Ok(delivered) => {
                    if offer_id.is_some() {
                        active_entries.push((Arc::clone(ch), delivered.external_id.clone()));
                    }
                    report.delivered.push(delivered);
                }
                Err(err) => {
                    report.degraded.push(format!("{}: {err}", ch.id()));
                }
            }
        }

        if let Some(oid) = offer_id
            && !active_entries.is_empty()
        {
            let mut active = self.active_by_offer.lock().await;
            active.insert(oid, active_entries);
        }

        report
    }

    /// Resolves `offer_id` with first-answer-wins semantics (`F02`), dismissing alerts on all other channels.
    /// Returns `Ok(true)` for the winning resolution and `Ok(false)` if a duplicate answer arrived afterwards.
    pub async fn resolve_offer_action(&self, action: NotificationAction) -> bool {
        let offer_id = match action {
            NotificationAction::Accept { offer_id } | NotificationAction::Decline { offer_id } => {
                offer_id
            }
            NotificationAction::OpenDetails { .. } | NotificationAction::Dismissed { .. } => {
                return false;
            }
        };

        {
            let mut resolved = self.resolved_offers.lock().await;
            if resolved.contains_key(&offer_id) {
                return false;
            }
            resolved.insert(offer_id, action);
        }

        let alerts = {
            let mut active = self.active_by_offer.lock().await;
            active.remove(&offer_id).unwrap_or_default()
        };

        for (ch, ext_id) in alerts {
            let _ = ch.dismiss(&ext_id).await;
        }
        true
    }
}
