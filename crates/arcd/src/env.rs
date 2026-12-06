//! Environment directory resolution (`I13`) and root/system-directory safety guards (`I12`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use tracing::warn;

/// Checks whether the current process is running as root/UID 0 (`I12`) and validates `data_dir`
/// against system directories.
pub fn enforce_root_and_dir_policy(data_dir: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        if is_running_as_root() {
            warn!(
                uid = 0,
                data_dir = %data_dir.display(),
                "running arcd as root is discouraged; refusing to write into system directories by default"
            );
            if is_system_directory(data_dir) {
                bail!(
                    "refusing to use system directory `{}` while running as root (pass an explicit non-system --data-dir)",
                    data_dir.display()
                );
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = data_dir;
    }
    Ok(())
}

/// Resolves and initializes the writable daemon data directory with `I13` fallbacks.
pub fn resolve_data_dir(explicit: Option<&Path>) -> anyhow::Result<PathBuf> {
    resolve_data_dir_with(explicit, |k| std::env::var(k).ok())
}

/// Resolves and initializes the writable daemon data directory using a custom environment lookup.
pub fn resolve_data_dir_with(
    explicit: Option<&Path>,
    env_get: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<PathBuf> {
    if let Some(dir) = explicit {
        ensure_writable_dir(dir).with_context(|| {
            format!("failed to prepare explicit --data-dir `{}`", dir.display())
        })?;
        return Ok(dir.to_path_buf());
    }

    if let Some(env_dir) = env_get("ARC_DATA_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            ensure_writable_dir(&p)
                .with_context(|| format!("failed to prepare ARC_DATA_DIR `{}`", p.display()))?;
            return Ok(p);
        }
    }

    let primary = primary_data_dir_candidate(&env_get);
    if let Some(candidate) = primary {
        match ensure_writable_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) => {
                warn!(
                    path = %candidate.display(),
                    error = %err,
                    "primary data directory unavailable or read-only; falling back to temp directory"
                );
            }
        }
    } else {
        warn!(
            "$HOME and XDG data directory environment variables are unset; falling back to temp directory"
        );
    }

    let fallback = temp_fallback_data_dir(&env_get);
    ensure_writable_dir(&fallback).with_context(|| {
        format!(
            "failed to prepare fallback data dir `{}`",
            fallback.display()
        )
    })?;
    Ok(fallback)
}

/// Resolves the default receive/download directory (`~/Downloads/Arc` or `<data_dir>/downloads`).
#[must_use]
pub fn resolve_default_downloads_dir(data_dir: &Path) -> PathBuf {
    #[cfg(unix)]
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);

    if let Some(h) = home {
        let candidate = h.join("Downloads").join("Arc");
        if ensure_writable_dir(&candidate).is_ok() {
            return candidate;
        }
    }
    let fallback = data_dir.join("downloads");
    let _ = ensure_writable_dir(&fallback);
    fallback
}

fn primary_data_dir_candidate(env_get: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        if let Some(xdg) = env_get("XDG_DATA_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed).join("arc"));
            }
        }
        if let Some(home) = env_get("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                return Some(
                    PathBuf::from(trimmed)
                        .join(".local")
                        .join("share")
                        .join("arc"),
                );
            }
        }
        None
    }

    #[cfg(windows)]
    {
        for key in ["LOCALAPPDATA", "APPDATA", "USERPROFILE"] {
            if let Some(val) = env_get(key) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    let base = PathBuf::from(trimmed);
                    return Some(if key == "USERPROFILE" {
                        base.join(".arc")
                    } else {
                        base.join("arc")
                    });
                }
            }
        }
        None
    }
}

fn temp_fallback_data_dir(env_get: &impl Fn(&str) -> Option<String>) -> PathBuf {
    let base = env_get("TMPDIR")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from);
    #[cfg(unix)]
    {
        let uid = current_unix_uid().unwrap_or(0);
        base.join(format!("arc-data-{uid}"))
    }
    #[cfg(not(unix))]
    {
        base.join("arc-data")
    }
}

fn ensure_writable_dir(dir: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() {
        bail!("refusing symlink data directory `{}`", dir.display());
    }
    if !meta.is_dir() {
        bail!("`{}` exists and is not a directory", dir.display());
    }
    if arc_safety::is_dir_read_only(&meta) {
        bail!("directory `{}` is read-only", dir.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    // Verify actual write access (handles read-only mounts or DAC permissions).
    let probe = dir.join(format!(".arc-write-probe-{}", std::process::id()));
    let _ = fs::remove_file(&probe);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// Returns `true` when running with effective Unix UID 0 (`I12`).
#[cfg(unix)]
#[must_use]
pub fn is_running_as_root() -> bool {
    current_unix_uid() == Some(0)
}

#[cfg(unix)]
fn current_unix_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;

    if let Ok(meta) = fs::metadata("/proc/self") {
        return Some(meta.uid());
    }

    let probe = std::env::temp_dir().join(format!(".arc-arcd-uid-{}", std::process::id()));
    let _ = fs::remove_file(&probe);
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .ok()?;
    let uid = file.metadata().ok()?.uid();
    drop(file);
    let _ = fs::remove_file(&probe);
    Some(uid)
}

#[cfg(unix)]
fn is_system_directory(dir: &Path) -> bool {
    const SYSTEM_PREFIXES: &[&str] = &[
        "/etc", "/usr", "/bin", "/sbin", "/lib", "/lib64", "/boot", "/sys", "/proc", "/dev",
        "/var/lib",
    ];
    if dir == Path::new("/") {
        return true;
    }
    SYSTEM_PREFIXES
        .iter()
        .any(|prefix| dir.starts_with(Path::new(prefix)))
}
