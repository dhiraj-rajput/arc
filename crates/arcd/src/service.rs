//! Cross-platform daemon auto-start service installer/uninstaller (`K14`, §5.2).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context;

/// Outcome of `arc daemon install` or `arc daemon uninstall`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceOutcome {
    /// Action performed (`"install"` or `"uninstall"`).
    pub action: String,
    /// Target OS service unit / plist / task file path.
    pub service_path: PathBuf,
    /// `true` if service definition now exists on disk.
    pub installed: bool,
    /// Human-readable outcome explanation.
    pub detail: String,
}

/// Resolves the default user-level service file path under optional `config_root` override.
#[must_use]
pub fn resolve_service_path(config_root_override: Option<&Path>) -> PathBuf {
    let root = config_root_override.map_or_else(default_config_root, Path::to_path_buf);

    #[cfg(target_os = "linux")]
    {
        root.join("systemd").join("user").join("arcd.service")
    }

    #[cfg(target_os = "macos")]
    {
        root.join("LaunchAgents").join("dev.arc-share.arcd.plist")
    }

    #[cfg(windows)]
    {
        root.join("arc").join("arcd-task.xml")
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        root.join("arc").join("arcd.service")
    }
}

/// Writes the user-level service definition for `arcd` and registers it with the OS (`K14`).
///
/// A dry run changes nothing. With a custom configuration root the file is written but not
/// registered, because the OS service manager would not read it from there.
pub fn install_service(
    daemon_bin: &Path,
    data_dir: &Path,
    config_root_override: Option<&Path>,
    dry_run: bool,
) -> anyhow::Result<ServiceOutcome> {
    let service_path = resolve_service_path(config_root_override);
    let outcome = |installed, detail| ServiceOutcome {
        action: "install".to_owned(),
        service_path: service_path.clone(),
        installed,
        detail,
    };
    if dry_run {
        let detail = format!(
            "dry run: nothing changed; would write and register {}",
            service_path.display()
        );
        return Ok(outcome(false, detail));
    }

    if let Some(parent) = service_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create service dir `{}`", parent.display()))?;
    }
    fs::write(&service_path, render_service_file(daemon_bin, data_dir))
        .with_context(|| format!("failed to write service file `{}`", service_path.display()))?;

    let note = if config_root_override.is_some() {
        "not registered because of --config-root".to_owned()
    } else {
        activate_service(&service_path)?
    };
    let detail = format!(
        "wrote service definition at {}; {note}",
        service_path.display()
    );
    Ok(outcome(true, detail))
}

/// Unregisters and removes the user-level `arcd` service definition (`K14`).
pub fn uninstall_service(
    config_root_override: Option<&Path>,
    dry_run: bool,
) -> anyhow::Result<ServiceOutcome> {
    let service_path = resolve_service_path(config_root_override);
    let outcome = |installed, detail| ServiceOutcome {
        action: "uninstall".to_owned(),
        service_path: service_path.clone(),
        installed,
        detail,
    };
    if dry_run {
        let detail = format!(
            "dry run: nothing changed; would unregister and remove {}",
            service_path.display()
        );
        return Ok(outcome(service_path.exists(), detail));
    }
    if !service_path.exists() {
        let detail = format!("service file {} was not installed", service_path.display());
        return Ok(outcome(false, detail));
    }
    if config_root_override.is_none() {
        deactivate_service(&service_path)?;
    }
    fs::remove_file(&service_path)
        .with_context(|| format!("failed to remove service file `{}`", service_path.display()))?;
    let detail = format!("removed service file {}", service_path.display());
    Ok(outcome(false, detail))
}

fn default_config_root() -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg);
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home).join(".config");
        }
        PathBuf::from("/tmp")
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home).join("Library");
        }
        PathBuf::from("/tmp")
    }

    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA")
            && !appdata.is_empty()
        {
            return PathBuf::from(appdata);
        }
        std::env::temp_dir()
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        std::env::temp_dir()
    }
}

#[cfg(any(windows, target_os = "macos", test))]
fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(target_os = "macos")]
fn render_service_file(daemon_bin: &Path, data_dir: &Path) -> Vec<u8> {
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
         </dict>\n</plist>\n"
    )
    .into_bytes()
}

/// Task Scheduler definition, encoded as UTF-16 with a byte order mark as `schtasks` expects.
#[cfg(windows)]
fn render_service_file(daemon_bin: &Path, data_dir: &Path) -> Vec<u8> {
    let exe = escape_xml(&daemon_bin.to_string_lossy());
    let dir = escape_xml(&data_dir.to_string_lossy());
    let user = escape_xml(&format!(
        "{}\\{}",
        std::env::var("USERDOMAIN").unwrap_or_default(),
        std::env::var("USERNAME").unwrap_or_default()
    ));
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
         <Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
           <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>\r\n\
           <Principals><Principal id=\"Author\"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType></Principal></Principals>\r\n\
           <Settings><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\
         <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit></Settings>\r\n\
           <Actions Context=\"Author\"><Exec><Command>{exe}</Command><Arguments>--data-dir &quot;{dir}&quot;</Arguments></Exec></Actions>\r\n\
         </Task>\r\n"
    );
    std::iter::once(0xFEFF)
        .chain(xml.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[cfg(not(any(target_os = "macos", windows)))]
fn render_service_file(daemon_bin: &Path, data_dir: &Path) -> Vec<u8> {
    format!(
        "[Unit]\nDescription=Arc peer-to-peer file sharing daemon\nAfter=network-online.target\n\n\
         [Service]\nType=simple\nExecStart=\"{}\" --data-dir \"{}\"\nRestart=on-failure\nRestartSec=2\n\n\
         [Install]\nWantedBy=default.target\n",
        daemon_bin.display(),
        data_dir.display()
    )
    .into_bytes()
}

/// Runs an OS service manager command and reports its own message on failure.
fn run_manager(program: &str, args: &[&std::ffi::OsStr]) -> anyhow::Result<()> {
    let output = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("failed to run `{program}`"))?;
    if output.status.success() {
        return Ok(());
    }
    anyhow::bail!(
        "`{program}` failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

#[cfg(windows)]
const TASK_NAME: &str = "Arc\\arcd";

#[cfg(windows)]
fn activate_service(service_path: &Path) -> anyhow::Result<String> {
    run_manager(
        "schtasks",
        &[
            "/Create".as_ref(),
            "/TN".as_ref(),
            TASK_NAME.as_ref(),
            "/XML".as_ref(),
            service_path.as_os_str(),
            "/F".as_ref(),
        ],
    )?;
    Ok(format!("registered scheduled task {TASK_NAME}"))
}

#[cfg(windows)]
fn deactivate_service(_service_path: &Path) -> anyhow::Result<()> {
    run_manager(
        "schtasks",
        &[
            "/Delete".as_ref(),
            "/TN".as_ref(),
            TASK_NAME.as_ref(),
            "/F".as_ref(),
        ],
    )
}

#[cfg(target_os = "macos")]
fn activate_service(service_path: &Path) -> anyhow::Result<String> {
    run_manager(
        "launchctl",
        &["load".as_ref(), "-w".as_ref(), service_path.as_os_str()],
    )?;
    Ok("loaded LaunchAgent".to_owned())
}

#[cfg(target_os = "macos")]
fn deactivate_service(service_path: &Path) -> anyhow::Result<()> {
    run_manager("launchctl", &["unload".as_ref(), service_path.as_os_str()])
}

#[cfg(not(any(target_os = "macos", windows)))]
fn activate_service(_service_path: &Path) -> anyhow::Result<String> {
    run_manager("systemctl", &["--user".as_ref(), "daemon-reload".as_ref()])?;
    run_manager(
        "systemctl",
        &[
            "--user".as_ref(),
            "enable".as_ref(),
            "arcd.service".as_ref(),
        ],
    )?;
    Ok("enabled via systemctl --user".to_owned())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn deactivate_service(_service_path: &Path) -> anyhow::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_cannot_inject_markup() {
        assert_eq!(escape_xml("a&b<\"c\">"), "a&amp;b&lt;&quot;c&quot;&gt;");
    }
}
