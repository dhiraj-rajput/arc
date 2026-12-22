//! Cross-platform OS notification routing, terminal fallbacks (`H03`–`H07`, `H10`–`H11`),
//! opt-in push webhooks (`H17`–`H18`), and first-answer-wins dismissal (`F02`).
#![forbid(unsafe_code)]

pub mod desktop;
pub mod push;
mod router;
mod types;

pub use desktop::{DesktopNotifier, TerminalBellNotifier, format_summary_and_body};
pub use push::{HttpPushTransport, PushHookConfig, PushHookNotifier, PushTransport};
pub use router::NotificationRouter;
pub use types::{
    BoxFuture, ChannelCapability, DeliveredAlert, DispatchReport, NotificationAction,
    NotificationPayload, Notifier, NotifyError, interpret_click_action,
};
