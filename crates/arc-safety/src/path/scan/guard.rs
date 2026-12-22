//! Root/`$HOME` safeguards (`B23`) and per-ancestor DAG symlink loop detection (`B07`).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Platform directory identity key for cycle detection along a single ancestor chain.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct DirKey {
    #[cfg(unix)]
    dev_ino: (u64, u64),
    #[cfg(not(unix))]
    canonical: PathBuf,
}

impl DirKey {
    pub(super) fn from_entry(path: &Path, meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let _ = path;
            Self {
                dev_ino: (meta.dev(), meta.ino()),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            Self {
                canonical: fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
            }
        }
    }
}

/// Active ancestor set for a single branch in the traversal tree.
///
/// Tracking ancestors per-branch (rather than globally) rejects true symlink cycles
/// while still permitting non-cyclic DAG symlinks pointing to shared directories.
#[derive(Debug, Clone, Default)]
pub(super) struct AncestorSet {
    active: HashSet<DirKey>,
}

impl AncestorSet {
    pub(super) fn with_root(path: &Path, meta: &fs::Metadata) -> Self {
        let mut active = HashSet::new();
        active.insert(DirKey::from_entry(path, meta));
        Self { active }
    }

    /// Returns an extended ancestor set if `path`/`meta` is not already an ancestor of this branch,
    /// or `None` if entering it would create a cycle.
    pub(super) fn push_child(&self, path: &Path, meta: &fs::Metadata) -> Option<Self> {
        let key = DirKey::from_entry(path, meta);
        if self.active.contains(&key) {
            return None;
        }
        let mut next = self.active.clone();
        next.insert(key);
        Some(Self { active: next })
    }
}

/// Returns `true` if `root` points to a filesystem root or the current user's `$HOME` directory.
pub(super) fn is_root_or_home(root: &Path) -> bool {
    if root == Path::new("/") || (root.is_absolute() && root.parent().is_none()) {
        return true;
    }

    let canonical_root = fs::canonicalize(root).ok();
    if canonical_root
        .as_ref()
        .is_some_and(|p| p.parent().is_none() || p == Path::new("/"))
    {
        return true;
    }

    for var in ["HOME", "USERPROFILE"] {
        if let Some(home_os) = std::env::var_os(var)
            && !home_os.is_empty()
        {
            let home_path = PathBuf::from(home_os);
            if root == home_path {
                return true;
            }
            if let (Some(canon_root), Ok(canon_home)) =
                (&canonical_root, fs::canonicalize(&home_path))
                && canon_root == &canon_home
            {
                return true;
            }
        }
    }
    false
}
