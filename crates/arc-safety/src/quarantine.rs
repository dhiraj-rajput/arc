//! OS quarantine marker helpers (`C19`) with safe `#[deny(unsafe_code)]` fallbacks.

use std::path::Path;

use crate::error::SafetyError;
use crate::terminal::sanitize_display;

/// Outcome of applying an OS quarantine/download origin marker (`C19`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuarantineOutcome {
    /// Quarantine metadata was written on the destination file.
    Applied,
    /// Skipped because the sending contact is marked `fully_trusted`.
    SkippedTrusted,
    /// Host filesystem does not support extended attributes / streams (non-fatal).
    UnsupportedFs,
}

/// Applies the platform-appropriate quarantine / origin marker to `path` unless `fully_trusted` is `true` (`C19`).
pub fn apply_quarantine(
    path: &Path,
    origin_label: &str,
    fully_trusted: bool,
) -> Result<QuarantineOutcome, SafetyError> {
    if fully_trusted {
        return Ok(QuarantineOutcome::SkippedTrusted);
    }
    let clean_origin = sanitize_display(origin_label, 128).replace(['\r', '\n'], "");

    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        use std::io::Write as _;

        let mut ads = path.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        let ads_path = std::path::PathBuf::from(ads);
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&ads_path)?;
        let content =
            format!("[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=arc://{clean_origin}\r\n");
        file.write_all(content.as_bytes())?;
        Ok(QuarantineOutcome::Applied)
    }

    #[cfg(target_os = "macos")]
    {
        let value = format!("0081;00000000;Arc;{clean_origin}");
        set_xattr_safe(path, "com.apple.quarantine", value.as_bytes())
    }

    #[cfg(target_os = "linux")]
    {
        let value = format!("arc://{clean_origin}");
        set_xattr_safe(path, "user.xdg.origin.url", value.as_bytes())
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (path, clean_origin);
        Ok(QuarantineOutcome::UnsupportedFs)
    }
}

/// Checks whether a platform quarantine/origin marker exists on `path` (`C19`).
#[must_use]
pub fn has_quarantine_marker(path: &Path) -> bool {
    #[cfg(windows)]
    {
        let mut ads = path.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        std::fs::read_to_string(ads)
            .map(|s| s.contains("ZoneId=3"))
            .unwrap_or(false)
    }

    #[cfg(target_os = "macos")]
    {
        let mut buf = [0u8; 256];
        rustix::fs::getxattr(path, "com.apple.quarantine", &mut buf).is_ok()
    }

    #[cfg(target_os = "linux")]
    {
        let mut buf = [0u8; 256];
        rustix::fs::getxattr(path, "user.xdg.origin.url", &mut buf).is_ok()
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = path;
        false
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn set_xattr_safe(
    path: &Path,
    name: &str,
    value: &[u8],
) -> Result<QuarantineOutcome, SafetyError> {
    match rustix::fs::setxattr(path, name, value, rustix::fs::XattrFlags::empty()) {
        Ok(()) => Ok(QuarantineOutcome::Applied),
        Err(err)
            if err == rustix::io::Errno::OPNOTSUPP
                || err == rustix::io::Errno::NOSYS
                || err == rustix::io::Errno::NOTSUP =>
        {
            Ok(QuarantineOutcome::UnsupportedFs)
        }
        Err(err) => Err(SafetyError::Io(std::io::Error::from(err))),
    }
}
