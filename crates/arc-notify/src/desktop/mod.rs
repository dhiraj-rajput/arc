//! OS desktop notification adapters (Linux/FreeBSD XDG D-Bus, macOS Notification Center,
//! Windows `WinRT` toasts, plus safe terminal bell fallback).

mod bell;
#[cfg(target_os = "macos")]
mod macos;
mod platform;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod xdg;

pub use bell::TerminalBellNotifier;
pub use platform::{DesktopNotifier, format_summary_and_body};
