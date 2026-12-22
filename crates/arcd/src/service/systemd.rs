//! Linux `systemd --user` unit rendering and lifecycle management.

#![cfg_attr(any(target_os = "macos", windows), allow(dead_code))]

use std::path::Path;

use super::run_manager;

/// Escapes `"`, `\`, and `%` specifiers for a quoted argument in a systemd `ExecStart=` line.
pub(super) fn escape_systemd_arg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '\n' | '\r' => {}
            other => out.push(other),
        }
    }
    out
}

pub(super) fn render_unit(daemon_bin: &Path, data_dir: &Path) -> Vec<u8> {
    let exe = escape_systemd_arg(&daemon_bin.to_string_lossy());
    let dir = escape_systemd_arg(&data_dir.to_string_lossy());
    format!(
        "[Unit]\nDescription=Arc peer-to-peer file sharing daemon\n\n\
         [Service]\nType=simple\nExecStart=\"{exe}\" --data-dir \"{dir}\"\nRestart=on-failure\nRestartSec=2\n\n\
         [Install]\nWantedBy=default.target\n"
    )
    .into_bytes()
}

pub(super) fn activate_service(_service_path: &Path) -> anyhow::Result<String> {
    run_manager("systemctl", &["--user".as_ref(), "daemon-reload".as_ref()])?;
    run_manager(
        "systemctl",
        &[
            "--user".as_ref(),
            "enable".as_ref(),
            "--now".as_ref(),
            "arcd.service".as_ref(),
        ],
    )?;
    Ok("enabled and started via systemctl --user".to_owned())
}

pub(super) fn deactivate_service(_service_path: &Path) -> anyhow::Result<()> {
    run_manager(
        "systemctl",
        &[
            "--user".as_ref(),
            "disable".as_ref(),
            "--now".as_ref(),
            "arcd.service".as_ref(),
        ],
    )
}

pub(super) fn post_uninstall_refresh() {
    let _ = run_manager("systemctl", &["--user".as_ref(), "daemon-reload".as_ref()]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_unit_escapes_specifiers_and_omits_system_network_target() {
        let rendered = String::from_utf8(render_unit(
            Path::new("/opt/arc 100%/bin/arcd"),
            Path::new("/home/u/data\"dir\\x"),
        ))
        .unwrap_or_default();
        assert!(rendered.contains("100%%"));
        assert!(rendered.contains("\\\""));
        assert!(rendered.contains("\\\\x"));
        assert!(!rendered.contains("network-online.target"));
    }
}
