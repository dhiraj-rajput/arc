//! OS desktop notification adapters (`notify-rust` on Linux/macOS + safe terminal bell fallback).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{
    BoxFuture, ChannelCapability, DeliveredAlert, NotificationPayload, Notifier, NotifyError,
};

static ALERT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Terminal bell / OSC 9 lightweight fallback notifier (`H03`).
#[derive(Debug, Default)]
pub struct TerminalBellNotifier {
    emitted: Mutex<Vec<String>>,
    write_stdout: bool,
}

impl TerminalBellNotifier {
    /// Creates a bell notifier; when `write_stdout` is `false`, captures output cleanly for tests.
    #[must_use]
    pub const fn new(write_stdout: bool) -> Self {
        Self {
            emitted: Mutex::new(Vec::new()),
            write_stdout,
        }
    }

    /// Returns captured fallback messages recorded by this instance.
    #[must_use]
    pub fn recorded_messages(&self) -> Vec<String> {
        self.emitted.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Notifier for TerminalBellNotifier {
    fn id(&self) -> &'static str {
        "terminal-bell"
    }

    fn capabilities(&self) -> BoxFuture<'_, ChannelCapability> {
        Box::pin(async {
            ChannelCapability {
                supports_buttons: false,
                available: true,
            }
        })
    }

    fn notify(
        &self,
        payload: &NotificationPayload,
    ) -> BoxFuture<'_, Result<DeliveredAlert, NotifyError>> {
        let (summary, body) = format_summary_and_body(payload);
        let id_num = ALERT_SEQ.fetch_add(1, Ordering::Relaxed);
        let line = format!("\x07{summary}: {body}");
        if let Ok(mut guard) = self.emitted.lock() {
            guard.push(format!("{summary}: {body}"));
        }
        if self.write_stdout {
            use std::io::Write as _;
            let mut stderr = std::io::stderr();
            let _ = writeln!(stderr, "\x1b]9;{line}\x07");
        }
        Box::pin(async move {
            Ok(DeliveredAlert {
                channel_id: "terminal-bell".to_owned(),
                external_id: format!("bell-{id_num}"),
                buttons_shown: false,
            })
        })
    }
}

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
}

fn format_summary_and_body(payload: &NotificationPayload) -> (String, String) {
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

#[cfg(target_os = "linux")]
async fn probe_desktop_capabilities() -> ChannelCapability {
    match tokio::task::spawn_blocking(notify_rust::get_capabilities).await {
        Ok(Ok(caps)) => ChannelCapability {
            supports_buttons: caps.iter().any(|c| c == "actions"),
            available: true,
        },
        Ok(Err(_)) | Err(_) => ChannelCapability {
            supports_buttons: false,
            available: false,
        },
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(clippy::unused_async)]
async fn probe_desktop_capabilities() -> ChannelCapability {
    ChannelCapability {
        supports_buttons: false,
        available: cfg!(target_os = "macos"),
    }
}

#[cfg(target_os = "linux")]
async fn send_desktop_notification(
    payload: &NotificationPayload,
) -> Result<DeliveredAlert, NotifyError> {
    let caps = probe_desktop_capabilities().await;
    if !caps.available {
        return Err(NotifyError::Unavailable(
            "XDG D-Bus notification daemon is not running".to_owned(),
        ));
    }

    let (summary, body) = format_summary_and_body(payload);
    let mut notif = notify_rust::Notification::new();
    notif.summary(&summary).body(&body).appname("Arc");
    let show_buttons =
        matches!(payload, NotificationPayload::IncomingOffer { .. }) && caps.supports_buttons;
    if show_buttons {
        notif.action("accept", "Accept");
        notif.action("decline", "Decline");
    }

    let handle = notif
        .show_async()
        .await
        .map_err(|e| NotifyError::Unavailable(e.to_string()))?;
    let ext_id = handle.id().to_string();
    Ok(DeliveredAlert {
        channel_id: "desktop".to_owned(),
        external_id: ext_id,
        buttons_shown: show_buttons,
    })
}

#[cfg(target_os = "macos")]
async fn send_desktop_notification(
    payload: &NotificationPayload,
) -> Result<DeliveredAlert, NotifyError> {
    let (summary, body) = format_summary_and_body(payload);
    let summary_c = summary.clone();
    let body_c = body.clone();
    let res = tokio::task::spawn_blocking(move || {
        notify_rust::Notification::new()
            .summary(&summary_c)
            .body(&body_c)
            .appname("Arc")
            .show()
    })
    .await
    .map_err(|e| NotifyError::Unavailable(e.to_string()))?;
    match res {
        Ok(_) => {
            let id_num = ALERT_SEQ.fetch_add(1, Ordering::Relaxed);
            Ok(DeliveredAlert {
                channel_id: "desktop".to_owned(),
                external_id: format!("macos-{id_num}"),
                buttons_shown: false,
            })
        }
        Err(err) => Err(NotifyError::Unavailable(err.to_string())),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[allow(clippy::unused_async)]
async fn send_desktop_notification(
    _payload: &NotificationPayload,
) -> Result<DeliveredAlert, NotifyError> {
    Err(NotifyError::Unavailable(
        "desktop action notifications require Windows AUMID registration (Phase 5/install)"
            .to_owned(),
    ))
}
