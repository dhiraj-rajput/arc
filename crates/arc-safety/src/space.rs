//! Free-space and writability queries shared by every receive path.

use std::fs::Metadata;
use std::path::Path;

use crate::error::SafetyError;

/// Bytes available to this user on the volume that holds `path`.
///
/// `path` does not have to exist yet; its closest existing ancestor is measured.
pub fn available_space(path: &Path) -> Result<u64, SafetyError> {
    let existing = path
        .ancestors()
        .find(|p| !p.as_os_str().is_empty() && p.exists())
        .unwrap_or_else(|| Path::new("."));
    Ok(fs4::available_space(existing)?)
}

/// Returns `true` when permissions forbid creating entries in the directory.
///
/// Windows uses the read-only attribute on folders as a display hint (`Documents` often has
/// it) and still allows writes, so only Unix permission bits count. A real lack of access
/// surfaces when the write itself fails.
#[must_use]
pub fn is_dir_read_only(meta: &Metadata) -> bool {
    cfg!(unix) && meta.permissions().readonly()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_the_volume_of_a_missing_folder() {
        // nosemgrep: rust.lang.security.temp-dir.temp-dir
        let missing = std::env::temp_dir().join("arc-space-probe/not/created");
        assert!(available_space(&missing).is_ok_and(|bytes| bytes > 0 && bytes < u64::MAX));
    }
}
