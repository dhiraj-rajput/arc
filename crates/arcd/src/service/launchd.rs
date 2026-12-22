//! macOS `launchd` `LaunchAgent` plist rendering and lifecycle management.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::path::Path;

use super::escape_xml;
#[cfg(target_os = "macos")]
use super::{run_manager, run_manager_output};

pub(super) fn render_plist(daemon_bin: &Path, data_dir: &Path) -> Vec<u8> {
    let exe = escape_xml(&daemon_bin.to_string_lossy());
    let dir = escape_xml(&data_dir.to_string_lossy());
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
           <key>Label</key><string>dev.arc-share.arcd</string>\n\
           <key>ProgramArguments</key>\n\
           <array><string>{exe}</string><string>--data-dir</string><string>{dir}</string></array>\n\
           <key>RunAtLoad</key><true/>\n\
           <key>KeepAlive</key><true/>\n\
           <key>ThrottleInterval</key><integer>5</integer>\n\
         </dict>\n</plist>\n"
    )
    .into_bytes()
}

#[cfg(target_os = "macos")]
pub(super) fn activate_service(service_path: &Path) -> anyhow::Result<String> {
    if let Ok(uid) = arc_ipc::current_unix_uid() {
        let domain = format!("gui/{uid}");
        // Ignore bootout failure in case the agent was not previously loaded.
        let _ = run_manager_output(
            "launchctl",
            &[
                "bootout".as_ref(),
                domain.as_ref(),
                service_path.as_os_str(),
            ],
        );
        if run_manager(
            "launchctl",
            &[
                "bootstrap".as_ref(),
                domain.as_ref(),
                service_path.as_os_str(),
            ],
        )
        .is_ok()
        {
            return Ok(format!("bootstrapped LaunchAgent in {domain}"));
        }
    }
    run_manager(
        "launchctl",
        &["load".as_ref(), "-w".as_ref(), service_path.as_os_str()],
    )?;
    Ok("loaded LaunchAgent".to_owned())
}

#[cfg(target_os = "macos")]
pub(super) fn deactivate_service(service_path: &Path) -> anyhow::Result<()> {
    if let Ok(uid) = arc_ipc::current_unix_uid() {
        let domain = format!("gui/{uid}");
        if run_manager(
            "launchctl",
            &[
                "bootout".as_ref(),
                domain.as_ref(),
                service_path.as_os_str(),
            ],
        )
        .is_ok()
        {
            return Ok(());
        }
    }
    run_manager("launchctl", &["unload".as_ref(), service_path.as_os_str()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launchd_plist_includes_throttle_interval() {
        let plist = String::from_utf8(render_plist(
            Path::new("/usr/local/bin/arcd"),
            Path::new("/Users/a/Library/Application Support/arc"),
        ))
        .unwrap_or_default();
        assert!(plist.contains("<key>ThrottleInterval</key><integer>5</integer>"));
    }
}
