//! Windows 10/11 `WinRT` toast notification backend using safe environment-variable dispatch.

use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::desktop::format_summary_and_body;
use crate::{ChannelCapability, DeliveredAlert, NotificationPayload, NotifyError};

const CMD_TIMEOUT: Duration = Duration::from_secs(5);
const TOAST_GROUP: &str = "arc-share";
static WIN_ALERT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Static PowerShell `WinRT` toast script reading title, body, tag, and group exclusively from
/// process environment variables and constructing XML via DOM `CreateTextNode` (immune to both
/// shell injection and XML injection).
const SHOW_TOAST_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[void][Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
[void][Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]
$aumid = if (Test-Path 'HKCU:\Software\Classes\AppUserModelId\Arc.Share') { 'Arc.Share' } else { '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe' }
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml('<toast><visual><binding template="ToastGeneric"><text/><text/></binding></visual></toast>')
$nodes = $xml.GetElementsByTagName('text')
[void]$nodes.Item(0).AppendChild($xml.CreateTextNode($env:ARC_TOAST_TITLE))
[void]$nodes.Item(1).AppendChild($xml.CreateTextNode($env:ARC_TOAST_BODY))
$toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
$toast.Tag = $env:ARC_TOAST_TAG
$toast.Group = $env:ARC_TOAST_GROUP
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($aumid).Show($toast)
"#;

const DISMISS_TOAST_SCRIPT: &str = r"
$ErrorActionPreference = 'SilentlyContinue'
[void][Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
$aumid = if (Test-Path 'HKCU:\Software\Classes\AppUserModelId\Arc.Share') { 'Arc.Share' } else { '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe' }
[Windows.UI.Notifications.ToastNotificationManager]::History.Remove($env:ARC_TOAST_TAG, $env:ARC_TOAST_GROUP, $aumid)
";

fn is_interactive_windows_session() -> bool {
    match std::env::var("SESSIONNAME") {
        Ok(name) => {
            let trimmed = name.trim();
            !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("Services")
        }
        Err(_) => std::env::var_os("USERPROFILE").is_some(),
    }
}

#[allow(clippy::unused_async)]
pub(super) async fn probe_capabilities() -> ChannelCapability {
    ChannelCapability {
        supports_buttons: false,
        available: is_interactive_windows_session(),
    }
}

pub(super) async fn send_notification(
    payload: &NotificationPayload,
) -> Result<DeliveredAlert, NotifyError> {
    if !is_interactive_windows_session() {
        return Err(NotifyError::Unavailable(
            "Windows interactive desktop session is not available".to_owned(),
        ));
    }

    let (summary, body) = format_summary_and_body(payload);
    let id_num = WIN_ALERT_SEQ.fetch_add(1, Ordering::Relaxed);
    let tag = format!("arc-{id_num}");
    let tag_env = tag.clone();

    let output = tokio::time::timeout(
        CMD_TIMEOUT,
        tokio::task::spawn_blocking(move || {
            Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-WindowStyle",
                    "Hidden",
                    "-Command",
                    SHOW_TOAST_SCRIPT,
                ])
                .env("ARC_TOAST_TITLE", &summary)
                .env("ARC_TOAST_BODY", &body)
                .env("ARC_TOAST_TAG", &tag_env)
                .env("ARC_TOAST_GROUP", TOAST_GROUP)
                .output()
        }),
    )
    .await
    .map_err(|_| NotifyError::Unavailable("Windows toast notification timed out".to_owned()))?
    .map_err(|e| NotifyError::Unavailable(e.to_string()))?
    .map_err(|e| NotifyError::Unavailable(e.to_string()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(NotifyError::Unavailable(format!(
            "Windows toast notification failed: {}",
            stderr.trim()
        )));
    }

    Ok(DeliveredAlert {
        channel_id: "desktop".to_owned(),
        external_id: tag,
        buttons_shown: false,
    })
}

pub(super) async fn dismiss_notification(external_id: &str) -> Result<(), NotifyError> {
    if external_id.is_empty()
        || external_id.len() > 64
        || !external_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Ok(());
    }
    let tag = external_id.to_owned();
    let _ = tokio::time::timeout(
        CMD_TIMEOUT,
        tokio::task::spawn_blocking(move || {
            let _ = Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-WindowStyle",
                    "Hidden",
                    "-Command",
                    DISMISS_TOAST_SCRIPT,
                ])
                .env("ARC_TOAST_TAG", &tag)
                .env("ARC_TOAST_GROUP", TOAST_GROUP)
                .output();
        }),
    )
    .await;
    Ok(())
}
