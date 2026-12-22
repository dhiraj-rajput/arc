//! Terminal bell / OSC 9 lightweight fallback notifier (`H03`).

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::desktop::format_summary_and_body;
use crate::{
    BoxFuture, ChannelCapability, DeliveredAlert, NotificationPayload, Notifier, NotifyError,
};

const MAX_RECORDED_MESSAGES: usize = 64;
static ALERT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Terminal bell / OSC 9 lightweight fallback notifier (`H03`).
#[derive(Debug, Default)]
pub struct TerminalBellNotifier {
    emitted: Mutex<VecDeque<String>>,
    write_stdout: bool,
}

impl TerminalBellNotifier {
    /// Creates a bell notifier; when `write_stdout` is `false`, captures output cleanly for tests.
    #[must_use]
    pub const fn new(write_stdout: bool) -> Self {
        Self {
            emitted: Mutex::new(VecDeque::new()),
            write_stdout,
        }
    }

    /// Returns captured fallback messages recorded by this instance (bounded to 64 most recent).
    #[must_use]
    pub fn recorded_messages(&self) -> Vec<String> {
        self.emitted
            .lock()
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default()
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
        let formatted = format!("{summary}: {body}");
        if let Ok(mut guard) = self.emitted.lock() {
            while guard.len() >= MAX_RECORDED_MESSAGES {
                guard.pop_front();
            }
            guard.push_back(formatted.clone());
        }
        if self.write_stdout {
            use std::io::Write as _;
            let mut stderr = std::io::stderr();
            let _ = write!(stderr, "\x1b]9;{formatted}\x07");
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
