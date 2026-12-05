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
        root.join("LaunchAgents")
            .join("dev.arc-share.arcd.plist")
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

/// Renders and writes the OS service configuration for `arcd` (`K14`).
pub fn install_service(
    daemon_bin: &Path,
    data_dir: &Path,
    config_root_override: Option<&Path>,
    dry_run: bool,
) -> anyhow::Result<ServiceOutcome> {
    let service_path = resolve_service_path(config_root_override);
    if let Some(parent) = service_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create service dir `{}`", parent.display()))?;
    }

    let content = render_service_file(daemon_bin, data_dir);
    fs::write(&service_path, content.as_bytes())
        .with_context(|| format!("failed to write service file `{}`", service_path.display()))?;

    let mut detail = format!("wrote service definition at {}", service_path.display());
    if dry_run {
        detail.push_str(" (dry-run; OS service manager not invoked)");
    } else {
        let note = try_activate_service(&service_path);
        if !note.is_empty() {
            detail.push_str("; ");
            detail.push_str(&note);
        }
    }

    Ok(ServiceOutcome {
        action: "install".to_owned(),
        service_path,
        installed: true,
        detail,
    })
}

/// Removes the installed user-level `arcd` service definition (`K14`).
pub fn uninstall_service(
    config_root_override: Option<&Path>,
    dry_run: bool,
) -> anyhow::Result<ServiceOutcome> {
    let service_path = resolve_service_path(config_root_override);
    if !dry_run {
        try_deactivate_service(&service_path);
    }

    let removed = match fs::remove_file(&service_path) {
        Ok(()) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => {
            return Err(err).with_context(|| {
                format!("failed to remove service file `{}`", service_path.display())
            });
        }
    };

    let detail = if removed {
        format!("removed service file {}", service_path.display())
    } else {
        format!("service file {} was not installed", service_path.display())
    };

    Ok(ServiceOutcome {
        action: "uninstall".to_owned(),
        service_path,
        installed: false,
        detail,
    })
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

fn render_service_file(daemon_bin: &Path, data_dir: &Path) -> String {
    let exe = daemon_bin.display();
    let dir = data_dir.display();

    #[cfg(target_os = "macos")]
    {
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
    }

    #[cfg(windows)]
    {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n\
             <Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
               <Principals><Principal id=\"Author\"><LogonType>InteractiveToken</LogonType></Principal></Principals>\n\
               <Triggers><LogonTrigger><Enabled>true</Enabled></LogonTrigger></Triggers>\n\
               <Actions Context=\"Author\"><Exec><Command>{exe}</Command><Arguments>--data-dir \"{dir}\"</Arguments></Exec></Actions>\n\
             </Task>\n"
        )
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    {
        format!(
            "[Unit]\nDescription=Arc peer-to-peer file sharing daemon\nAfter=network-online.target\n\n\
             [Service]\nType=simple\nExecStart=\"{exe}\" --data-dir \"{dir}\"\nRestart=on-failure\nRestartSec=2\n\n\
             [Install]\nWantedBy=default.target\n"
        )
    }
}

fn try_activate_service(_service_path: &Path) -> String {
    #[cfg(target_os = "linux")]
    {
        match Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status()
        {
            Ok(s) if s.success() => {
                let _ = Command::new("systemctl")
                    .args(["--user", "enable", "arcd.service"])
                    .status();
                "enabled via systemctl --user".to_owned()
            }
            _ => "systemd user session inactive; file staged for systemd".to_owned(),
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("launchctl")
            .args(["load", "-w"])
            .arg(_service_path)
            .status();
        "staged LaunchAgent plist".to_owned()
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        String::new()
    }
}

fn try_deactivate_service(_service_path: &Path) {
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("systemctl")
            .args(["--user", "disable", "--now", "arcd.service"])
            .status();
    }

    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("launchctl")
            .args(["unload"])
            .arg(_service_path)
            .status();
    }
}
