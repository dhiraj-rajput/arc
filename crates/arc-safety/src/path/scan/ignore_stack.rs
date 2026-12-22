//! Nested `.arcignore` stack loading and parent-to-child rule evaluation.

use std::io;
use std::path::{Path, PathBuf};

use super::ScanOptions;
use super::walker::stat_entry;
use crate::error::SafetyError;
use crate::ignore::{ArcIgnore, IgnoreMatch};

pub(super) type IgnoreStack = Vec<(PathBuf, ArcIgnore)>;

pub(super) fn load_child_ignores(
    abs_dir: &Path,
    rel_dir: &Path,
    mut parent_ignores: IgnoreStack,
    opts: &ScanOptions,
) -> Result<IgnoreStack, SafetyError> {
    if !opts.respect_arcignore {
        return Ok(parent_ignores);
    }

    let ignore_path = abs_dir.join(".arcignore");
    let meta = match stat_entry(&ignore_path, opts.follow_symlinks) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(parent_ignores),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            if opts.strict_permissions {
                return Err(SafetyError::PermissionDenied {
                    path: abs_dir.to_path_buf(),
                });
            }
            return Ok(parent_ignores);
        }
        Err(err) => return Err(SafetyError::Io(err)),
    };

    if meta.is_file() {
        let parsed = match ArcIgnore::from_file(&ignore_path) {
            Ok(parsed) => parsed,
            Err(SafetyError::Io(err)) if err.kind() == io::ErrorKind::PermissionDenied => {
                if opts.strict_permissions {
                    return Err(SafetyError::PermissionDenied { path: ignore_path });
                }
                return Ok(parent_ignores);
            }
            Err(err) => return Err(err),
        };
        if !parsed.is_empty() {
            parent_ignores.push((rel_dir.to_path_buf(), parsed));
        }
    }
    Ok(parent_ignores)
}

/// Evaluates nested `.arcignore` rules in parent-to-child order so child `!negation`
/// rules can override matching ignore rules from outer `.arcignore` files.
pub(super) fn is_ignored_by_stack(
    ignores: &[(PathBuf, ArcIgnore)],
    rel_path: &Path,
    is_dir: bool,
) -> bool {
    let mut is_excluded = false;
    for (prefix, ignore) in ignores {
        let sub_rel = if prefix.as_os_str().is_empty() {
            Some(rel_path)
        } else {
            rel_path.strip_prefix(prefix).ok()
        };
        if let Some(rel) = sub_rel {
            match ignore.match_entry(rel, is_dir) {
                IgnoreMatch::NoMatch => {}
                IgnoreMatch::Ignored => is_excluded = true,
                IgnoreMatch::Negated => is_excluded = false,
            }
        }
    }
    is_excluded
}
