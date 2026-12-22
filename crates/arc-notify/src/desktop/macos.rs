//! macOS desktop notification backend via `notify-rust` with safe `osascript` fallback.

use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::desktop::format_summary_and_body;
use crate::{ChannelCapability, DeliveredAlert, NotificationPayload, NotifyError};

const CMD_TIMEOUT: Duration = Duration::from_secs(5);
static MACOS_ALERT_SEQ: AtomicU64 = AtomicU64::new(1);

pub(super) async fn probe_capabilities() -> ChannelCapability {
    let available = tokio::time::timeout(
        CMD_TIMEOUT,
        tokio::task::spawn_blocking(has_aqua_gui_session),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or(false);
    ChannelCapability {
        supports_buttons: false,
        available,
    }
}

fn has_aqua_gui_session() -> bool {
    let Ok(output) = Command::new("/bin/launchctl").arg("managername").output() else {
        return false;
    };
    output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "Aqua"
}

pub(super) async fn send_notification(
    payload: &NotificationPayload,
) -> Result<DeliveredAlert, NotifyError> {
    let caps = probe_capabilities().await;
    if !caps.available {
        return Err(NotifyError::Unavailable(
            "macOS Aqua GUI session is not available".to_owned(),
        ));
    }

    let (summary, body) = format_summary_and_body(payload);
    let summary_for_nr = summary.clone();
    let body_for_nr = body.clone();

    let primary = tokio::time::timeout(
        CMD_TIMEOUT,
        tokio::task::spawn_blocking(move || {
            notify_rust::Notification::new()
                .summary(&summary_for_nr)
                .body(&body_for_nr)
                .appname("Arc")
                .show()
                .map(|_| ())
                .map_err(|e| e.to_string())
        }),
    )
    .await;

    let delivered_primary = matches!(primary, Ok(Ok(Ok(()))));
    if !delivered_primary {
        // Fallback via `osascript` reading title/body exclusively from environment variables
        // so untrusted text is never interpolated into AppleScript source.
        let fallback = tokio::time::timeout(
            CMD_TIMEOUT,
            tokio::task::spawn_blocking(move || {
                Command::new("/usr/bin/osascript")
                    .arg("-e")
                    .arg(
                        "display notification (system attribute \"ARC_NOTIFY_BODY\") \
                         with title (system attribute \"ARC_NOTIFY_TITLE\")",
                    )
                    .env("ARC_NOTIFY_TITLE", &summary)
                    .env("ARC_NOTIFY_BODY", &body)
                    .output()
            }),
        )
        .await
        .map_err(|_| NotifyError::Unavailable("macOS notification command timed out".to_owned()))?
        .map_err(|e| NotifyError::Unavailable(e.to_string()))?
        .map_err(|e| NotifyError::Unavailable(e.to_string()))?;

        if !fallback.status.success() {
            let stderr = String::from_utf8_lossy(&fallback.stderr);
            return Err(NotifyError::Unavailable(format!(
                "macOS notification failed: {}",
                stderr.trim()
            )));
        }
    }

    let id_num = MACOS_ALERT_SEQ.fetch_add(1, Ordering::Relaxed);
    Ok(DeliveredAlert {
        channel_id: "desktop".to_owned(),
        external_id: format!("macos-{id_num}"),
        buttons_shown: false,
    })
}

#[allow(clippy::unused_async)]
pub(super) async fn dismiss_notification(_external_id: &str) -> Result<(), NotifyError> {
    Ok(())
}
