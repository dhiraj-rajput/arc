//! Cross-platform daemon auto-start service installer/uninstaller (`K14`, §5.2).

mod launchd;
mod systemd;
mod windows;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use anyhow::{Context, bail};
use tracing::warn;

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

/// Resolves the current `arcd` executable path, stripping Linux's `" (deleted)"` suffix
/// that `/proc/self/exe` appends after an in-place binary upgrade.
#[must_use]
pub fn resolve_daemon_exe() -> PathBuf {
    // nosemgrep: rust.lang.security.current-exe.current-exe
    let Ok(exe) = std::env::current_exe() else {
        return PathBuf::from("arcd");
    };
    #[cfg(target_os = "linux")]
    {
        strip_deleted_exe_suffix(exe)
    }
    #[cfg(not(target_os = "linux"))]
    {
        exe
    }
}

#[cfg(any(target_os = "linux", test))]
fn strip_deleted_exe_suffix(exe: PathBuf) -> PathBuf {
    if let Some(s) = exe.to_str()
        && let Some(stripped) = s.strip_suffix(" (deleted)")
        && !stripped.is_empty()
    {
        return PathBuf::from(stripped);
    }
    exe
}

/// Resolves the default user-level service file path under optional `config_root` override.
pub fn resolve_service_path(config_root_override: Option<&Path>) -> anyhow::Result<PathBuf> {
    let root = match config_root_override {
        Some(dir) => dir.to_path_buf(),
        None => default_config_root()?,
    };

    #[cfg(target_os = "linux")]
    {
        Ok(root.join("systemd").join("user").join("arcd.service"))
    }

    #[cfg(target_os = "macos")]
    {
        Ok(root.join("LaunchAgents").join("dev.arc-share.arcd.plist"))
    }

    #[cfg(windows)]
    {
        Ok(root.join("arc").join("arcd-task.xml"))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Ok(root.join("arc").join("arcd.service"))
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
    let service_path = resolve_service_path(config_root_override)?;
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
        activate_service(&service_path, daemon_bin)?
    };
    let detail = format!(
        "wrote service definition at {}; {note}",
        service_path.display()
    );
    Ok(outcome(true, detail))
}

/// Unregisters and removes the user-level `arcd` service definition (`K14`).
///
/// Deletes the service file even if the OS service manager reports it was already stopped
/// or unloaded, and refreshes the manager afterwards where applicable.
pub fn uninstall_service(
    config_root_override: Option<&Path>,
    dry_run: bool,
) -> anyhow::Result<ServiceOutcome> {
    let service_path = resolve_service_path(config_root_override)?;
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
    let warning = if config_root_override.is_none() {
        match deactivate_service(&service_path) {
            Ok(()) => None,
            Err(err) => {
                warn!(
                    error = %err,
                    path = %service_path.display(),
                    "service deactivation failed (may already be unloaded); removing service file anyway"
                );
                Some(err.to_string())
            }
        }
    } else {
        None
    };
    fs::remove_file(&service_path)
        .with_context(|| format!("failed to remove service file `{}`", service_path.display()))?;
    if config_root_override.is_none() {
        post_uninstall_refresh();
    }
    let detail = match warning {
        Some(w) => format!(
            "removed service file {} (deactivation note: {w})",
            service_path.display()
        ),
        None => format!("removed service file {}", service_path.display()),
    };
    Ok(outcome(false, detail))
}

fn default_config_root() -> anyhow::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Ok(PathBuf::from(xdg));
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return Ok(PathBuf::from(home).join(".config"));
        }
        bail!(
            "cannot resolve systemd user config dir: neither XDG_CONFIG_HOME nor HOME is set (pass --config-root)"
        );
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return Ok(PathBuf::from(home).join("Library"));
        }
        bail!("cannot resolve LaunchAgents dir: HOME is not set (pass --config-root)");
    }

    #[cfg(windows)]
    {
        for key in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(val) = std::env::var_os(key)
                && !val.is_empty()
            {
                return Ok(PathBuf::from(val));
            }
        }
        bail!(
            "cannot resolve AppData dir: neither APPDATA nor LOCALAPPDATA is set (pass --config-root)"
        );
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return Ok(PathBuf::from(home).join(".config"));
        }
        bail!("cannot resolve user config dir: HOME is not set (pass --config-root)");
    }
}

pub(super) fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(super) fn run_manager_output(program: &str, args: &[&OsStr]) -> anyhow::Result<Output> {
    Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("failed to run `{program}`"))
}

/// Runs an OS service manager command and reports both stdout and stderr on failure.
pub(super) fn run_manager(program: &str, args: &[&OsStr]) -> anyhow::Result<()> {
    let output = run_manager_output(program, args)?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    match (stderr.is_empty(), stdout.is_empty()) {
        (false, false) => bail!("`{program}` failed: {stderr} ({stdout})"),
        (false, true) => bail!("`{program}` failed: {stderr}"),
        (true, false) => bail!("`{program}` failed: {stdout}"),
        (true, true) => bail!("`{program}` failed with status {}", output.status),
    }
}

fn render_service_file(daemon_bin: &Path, data_dir: &Path) -> Vec<u8> {
    #[cfg(target_os = "macos")]
    {
        launchd::render_plist(daemon_bin, data_dir)
    }
    #[cfg(windows)]
    {
        windows::render_task_xml(daemon_bin, data_dir)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        systemd::render_unit(daemon_bin, data_dir)
    }
}

fn activate_service(service_path: &Path, daemon_bin: &Path) -> anyhow::Result<String> {
    #[cfg(target_os = "macos")]
    {
        let _ = daemon_bin;
        launchd::activate_service(service_path)
    }
    #[cfg(windows)]
    {
        windows::activate_service(service_path, daemon_bin)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = daemon_bin;
        systemd::activate_service(service_path)
    }
}

fn deactivate_service(service_path: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        launchd::deactivate_service(service_path)
    }
    #[cfg(windows)]
    {
        windows::deactivate_service(service_path)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        systemd::deactivate_service(service_path)
    }
}

fn post_uninstall_refresh() {
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        systemd::post_uninstall_refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_cannot_inject_markup() {
        assert_eq!(escape_xml("a&b<\"c\">"), "a&amp;b&lt;&quot;c&quot;&gt;");
    }

    #[test]
    fn linux_deleted_exe_suffix_is_stripped() {
        assert_eq!(
            strip_deleted_exe_suffix(PathBuf::from("/usr/local/bin/arcd (deleted)")),
            PathBuf::from("/usr/local/bin/arcd")
        );
        assert_eq!(
            strip_deleted_exe_suffix(PathBuf::from("/usr/local/bin/arcd")),
            PathBuf::from("/usr/local/bin/arcd")
        );
    }
}
