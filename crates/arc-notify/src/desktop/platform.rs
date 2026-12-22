//! Platform desktop notification adapter dispatching to Linux/FreeBSD XDG D-Bus,
//! macOS Notification Center, and Windows `WinRT` toasts.

use crate::{
    BoxFuture, ChannelCapability, DeliveredAlert, NotificationPayload, Notifier, NotifyError,
};

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use super::xdg as backend;

#[cfg(target_os = "macos")]
use super::macos as backend;

#[cfg(target_os = "windows")]
use super::windows as backend;

/// Cross-platform desktop notification adapter (`H03`–`H06`).
#[derive(Debug, Clone)]
pub struct DesktopNotifier {
    /// Whether desktop delivery is explicitly blocked by DND / Focus mode simulation.
    pub focus_mode_suppressed: bool,
}

impl Default for DesktopNotifier {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopNotifier {
    /// Constructs a default OS desktop notifier.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            focus_mode_suppressed: false,
        }
    }
}

impl Notifier for DesktopNotifier {
    fn id(&self) -> &'static str {
        "desktop"
    }

    fn capabilities(&self) -> BoxFuture<'_, ChannelCapability> {
        let suppressed = self.focus_mode_suppressed;
        Box::pin(async move {
            if suppressed {
                return ChannelCapability {
                    supports_buttons: false,
                    available: false,
                };
            }
            probe_desktop_capabilities().await
        })
    }

    fn notify(
        &self,
        payload: &NotificationPayload,
    ) -> BoxFuture<'_, Result<DeliveredAlert, NotifyError>> {
        let payload = payload.clone();
        let suppressed = self.focus_mode_suppressed;
        Box::pin(async move {
            if suppressed {
                return Err(NotifyError::Suppressed(
                    "Do-Not-Disturb / Focus mode active".to_owned(),
                ));
            }
            send_desktop_notification(&payload).await
        })
    }

    fn dismiss(&self, external_id: &str) -> BoxFuture<'_, Result<(), NotifyError>> {
        let id = external_id.to_owned();
        Box::pin(async move { dismiss_desktop_notification(&id).await })
    }
}

/// Formats a sanitized notification payload into a `(summary, body)` display pair.
#[must_use]
pub fn format_summary_and_body(payload: &NotificationPayload) -> (String, String) {
    match payload {
        NotificationPayload::IncomingOffer {
            sender_label,
            file_count,
            total_bytes,
            top_names,
            note,
            ..
        } => {
            let preview = if top_names.is_empty() {
                format!("{file_count} file(s)")
            } else {
                top_names.join(", ")
            };
            let note_part = note
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| format!(" — {s}"))
                .unwrap_or_default();
            (
                format!("Arc offer from {sender_label}"),
                format!("{file_count} file(s), {total_bytes} B: {preview}{note_part}"),
            )
        }
        NotificationPayload::TransferComplete {
            title, dest_dir, ..
        } => (
            format!("Arc complete: {title}"),
            format!("Saved to {dest_dir}"),
        ),
        NotificationPayload::TransferFailed {
            transfer_id,
            reason,
        } => (format!("Arc failed ({transfer_id})"), reason.clone()),
        NotificationPayload::SecurityAlert { summary } => {
            ("Arc security alert".to_owned(), summary.clone())
        }
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "macos",
    target_os = "windows"
))]
async fn probe_desktop_capabilities() -> ChannelCapability {
    backend::probe_capabilities().await
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "macos",
    target_os = "windows"
)))]
#[allow(clippy::unused_async)]
async fn probe_desktop_capabilities() -> ChannelCapability {
    ChannelCapability {
        supports_buttons: false,
        available: false,
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "macos",
    target_os = "windows"
))]
async fn send_desktop_notification(
    payload: &NotificationPayload,
) -> Result<DeliveredAlert, NotifyError> {
    backend::send_notification(payload).await
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "macos",
    target_os = "windows"
)))]
#[allow(clippy::unused_async)]
async fn send_desktop_notification(
    _payload: &NotificationPayload,
) -> Result<DeliveredAlert, NotifyError> {
    Err(NotifyError::Unavailable(
        "desktop notifications are not supported on this platform".to_owned(),
    ))
}

#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "macos",
    target_os = "windows"
))]
async fn dismiss_desktop_notification(external_id: &str) -> Result<(), NotifyError> {
    backend::dismiss_notification(external_id).await
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "macos",
    target_os = "windows"
)))]
#[allow(clippy::unused_async)]
async fn dismiss_desktop_notification(_external_id: &str) -> Result<(), NotifyError> {
    Ok(())
}
