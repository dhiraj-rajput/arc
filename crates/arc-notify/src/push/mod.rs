//! Opt-in push webhook / ntfy adapter with privacy redaction (`H18`) and bounded retries (`H17`).

mod http;
mod payload;

pub use http::{HttpPushTransport, PushHookNotifier, PushTransport};
pub use payload::{PushBody, PushHookConfig, build_push_body};
