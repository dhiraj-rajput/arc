//! Linux / FreeBSD XDG D-Bus desktop notification backend via `notify-rust`.

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};

use crate::desktop::format_summary_and_body;
use crate::{ChannelCapability, DeliveredAlert, NotificationPayload, NotifyError};

const MAX_ACTIVE_HANDLES: usize = 256;

#[derive(Default)]
struct ActiveHandleRegistry {
    handles: HashMap<String, notify_rust::NotificationHandle>,
    order: VecDeque<String>,
}

impl ActiveHandleRegistry {
    fn insert(&mut self, id: String, handle: notify_rust::NotificationHandle) {
        if let Some(existing) = self.handles.get_mut(&id) {
            *existing = handle;
            return;
        }
        while self.handles.len() >= MAX_ACTIVE_HANDLES {
            let Some(oldest) = self.order.pop_front() else {
                self.handles.clear();
                break;
            };
            self.handles.remove(&oldest);
        }
        self.order.push_back(id.clone());
        self.handles.insert(id, handle);
    }

    fn remove(&mut self, id: &str) -> Option<notify_rust::NotificationHandle> {
        let removed = self.handles.remove(id);
        if removed.is_some() {
            self.order.retain(|k| k != id);
        }
        removed
    }
}

static ACTIVE_XDG_HANDLES: LazyLock<Mutex<ActiveHandleRegistry>> =
    LazyLock::new(|| Mutex::new(ActiveHandleRegistry::default()));

pub(super) async fn probe_capabilities() -> ChannelCapability {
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

pub(super) async fn send_notification(
    payload: &NotificationPayload,
) -> Result<DeliveredAlert, NotifyError> {
    let caps = probe_capabilities().await;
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
    if let Ok(mut guard) = ACTIVE_XDG_HANDLES.lock() {
        guard.insert(ext_id.clone(), handle);
    }
    Ok(DeliveredAlert {
        channel_id: "desktop".to_owned(),
        external_id: ext_id,
        buttons_shown: show_buttons,
    })
}

pub(super) async fn dismiss_notification(external_id: &str) -> Result<(), NotifyError> {
    let handle = ACTIVE_XDG_HANDLES
        .lock()
        .ok()
        .and_then(|mut guard| guard.remove(external_id));
    if let Some(handle) = handle {
        let _ = tokio::task::spawn_blocking(move || handle.close()).await;
    }
    Ok(())
}
