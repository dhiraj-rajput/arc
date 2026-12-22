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
        apply_windows_ads(path, &clean_origin)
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
        std::fs::read_to_string(ads).is_ok_and(|s| s.contains("ZoneId=3"))
    }

    #[cfg(target_os = "macos")]
    {
        has_xattr(path, "com.apple.quarantine")
    }

    #[cfg(target_os = "linux")]
    {
        has_xattr(path, "user.xdg.origin.url")
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = path;
        false
    }
}

#[cfg(windows)]
fn apply_windows_ads(path: &Path, clean_origin: &str) -> Result<QuarantineOutcome, SafetyError> {
    use std::fs::OpenOptions;
    use std::io::Write as _;

    let mut ads = path.as_os_str().to_os_string();
    ads.push(":Zone.Identifier");
    let ads_path = std::path::PathBuf::from(ads);
    let mut file = match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&ads_path)
    {
        Ok(file) => file,
        Err(err) if is_windows_unsupported_ads_error(&err) => {
            return Ok(QuarantineOutcome::UnsupportedFs);
        }
        Err(err) => return Err(SafetyError::Io(err)),
    };
    let content = format!("[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=arc://{clean_origin}\r\n");
    match file.write_all(content.as_bytes()) {
        Ok(()) => Ok(QuarantineOutcome::Applied),
        Err(err) if is_windows_unsupported_ads_error(&err) => Ok(QuarantineOutcome::UnsupportedFs),
        Err(err) => Err(SafetyError::Io(err)),
    }
}

#[cfg(windows)]
fn is_windows_unsupported_ads_error(err: &std::io::Error) -> bool {
    // ERROR_INVALID_FUNCTION (1), ERROR_NOT_SUPPORTED (50), ERROR_INVALID_NAME (123).
    matches!(err.raw_os_error(), Some(1 | 50 | 123))
        || err.kind() == std::io::ErrorKind::Unsupported
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn set_xattr_safe(path: &Path, name: &str, value: &[u8]) -> Result<QuarantineOutcome, SafetyError> {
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

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn has_xattr(path: &Path, name: &str) -> bool {
    const MAX_DYNAMIC_XATTR_BYTES: usize = 65_536;
    let mut buf = [0u8; 256];
    match rustix::fs::getxattr(path, name, &mut buf) {
        Ok(_) => true,
        Err(err) if err == rustix::io::Errno::RANGE => {
            let mut empty = [0u8; 0];
            match rustix::fs::getxattr(path, name, &mut empty) {
                Ok(needed) if needed <= MAX_DYNAMIC_XATTR_BYTES => {
                    let mut dynamic = vec![0u8; needed];
                    match rustix::fs::getxattr(path, name, &mut dynamic) {
                        Ok(_) => true,
                        Err(e) if e == rustix::io::Errno::RANGE => true,
                        Err(_) => false,
                    }
                }
                Ok(_) => true,
                Err(_) => false,
            }
        }
        Err(_) => false,
    }
}
