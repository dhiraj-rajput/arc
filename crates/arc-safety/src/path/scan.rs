//! Sender-side directory scanning with symlink, special-file and ignore handling.

use super::*;

/// Scans a sender file or directory tree without following symlinks or opening special files.
///
/// - `B01`: Returns [`SafetyError::PathNotFound`] if `root` does not exist.
/// - `B02`: Preserves 0-byte regular files.
/// - `B03`: Records empty subdirectories (`is_dir: true`).
/// - `B04`: Refuses 0-file selections with [`SafetyError::EmptySelection`].
/// - `B05`: Preserves full `u64` file sizes (`> 4 GiB`).
/// - `B07`: Skips symlinks via `symlink_metadata`.
/// - `B09`: Skips FIFOs, sockets, and block/char devices without opening them.
/// - `B19`: Enforces [`MAX_COMPONENT_BYTES`] and [`MAX_PATH_BYTES`].
pub fn scan_sender_path(root: &Path) -> Result<Vec<ScannedFile>, SafetyError> {
    check_path_limits(root)?;

    let root_meta = match fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(SafetyError::PathNotFound {
                path: root.to_path_buf(),
            });
        }
        Err(e) => return Err(SafetyError::Io(e)),
    };

    let ft = root_meta.file_type();
    if ft.is_symlink() {
        return Err(SafetyError::EmptySelection);
    }
    if ft.is_file() {
        let file_name = root.file_name().ok_or_else(|| {
            SafetyError::InvalidPath("root file has no file name component".to_owned())
        })?;
        check_component_limit(root, file_name)?;
        return Ok(vec![ScannedFile {
            rel_path: PathBuf::from(file_name),
            abs_path: root.to_path_buf(),
            size: root_meta.len(),
            is_dir: false,
        }]);
    }
    if !ft.is_dir() {
        return Err(SafetyError::EmptySelection);
    }

    let mut results = Vec::new();
    let mut stack = vec![(root.to_path_buf(), PathBuf::new())];

    while let Some((abs_dir, rel_dir)) = stack.pop() {
        let mut dir_entries = Vec::new();
        for entry_res in fs::read_dir(&abs_dir)? {
            dir_entries.push(entry_res?);
        }
        dir_entries.sort_by_key(fs::DirEntry::file_name);

        let mut kept_children = 0usize;

        for entry in dir_entries {
            let name = entry.file_name();
            let child_abs = entry.path();
            let child_rel = if rel_dir.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                rel_dir.join(&name)
            };

            let meta = fs::symlink_metadata(&child_abs)?;
            let child_ft = meta.file_type();

            if child_ft.is_symlink() {
                continue;
            }
            if child_ft.is_dir() {
                check_component_limit(&child_abs, &name)?;
                check_path_limits(&child_abs)?;
                kept_children = kept_children.saturating_add(1);
                stack.push((child_abs, child_rel));
            } else if child_ft.is_file() {
                check_component_limit(&child_abs, &name)?;
                check_path_limits(&child_abs)?;
                kept_children = kept_children.saturating_add(1);
                results.push(ScannedFile {
                    rel_path: child_rel,
                    abs_path: child_abs,
                    size: meta.len(),
                    is_dir: false,
                });
            }
            // Any other file type (FIFO, socket, device) is skipped without opening (B09).
        }

        if !rel_dir.as_os_str().is_empty() && kept_children == 0 {
            results.push(ScannedFile {
                rel_path: rel_dir,
                abs_path: abs_dir,
                size: 0,
                is_dir: true,
            });
        }
    }

    if !results.iter().any(|entry| !entry.is_dir) {
        return Err(SafetyError::EmptySelection);
    }

    results.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(results)
}

/// Configuration options for [`scan_sender_path_with_opts`].
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanOptions {
    /// Follow directory and file symlinks while guarding against cycles (`B07`).
    pub follow_symlinks: bool,
    /// Fail immediately on unreadable files or directories instead of skipping (`B10`).
    pub strict_permissions: bool,
    /// Maximum allowed directory nesting depth (`B21`).
    pub max_depth: usize,
    /// Apply `.arcignore` gitignore-style exclusion rules (`B22`).
    pub respect_arcignore: bool,
    /// Allow sharing `/` or `$HOME` without raising [`SafetyError::RootOrHomeConfirmationRequired`] (`B23`).
    pub allow_root_or_home: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            follow_symlinks: false,
            strict_permissions: false,
            max_depth: 500,
            respect_arcignore: true,
            allow_root_or_home: false,
        }
    }
}

/// Entry skipped during sender scanning along with a human-readable reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    /// Path that was skipped.
    pub path: PathBuf,
    /// Explanation for why the entry was omitted.
    pub reason: String,
}

/// Output of [`scan_sender_path_with_opts`], containing kept entries and skipped diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanReport {
    /// Regular files and empty directories included in the transfer selection.
    pub files: Vec<ScannedFile>,
    /// Symlinks, special files, ignored paths, or unreadable entries omitted from selection.
    pub skipped: Vec<SkippedEntry>,
}

/// Scans a sender file or directory tree with configurable symlink, permission, depth,
/// `.arcignore`, and root/`$HOME` safety policies (`B07`, `B10`, `B21`–`B23`).
pub fn scan_sender_path_with_opts(
    root: &Path,
    opts: &ScanOptions,
) -> Result<ScanReport, SafetyError> {
    if !opts.allow_root_or_home && is_root_or_home(root) {
        return Err(SafetyError::RootOrHomeConfirmationRequired {
            path: root.to_path_buf(),
        });
    }

    check_path_limits(root)?;

    let root_meta = match stat_entry(root, opts.follow_symlinks) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SafetyError::PathNotFound {
                path: root.to_path_buf(),
            });
        }
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied && opts.strict_permissions => {
            return Err(SafetyError::PermissionDenied {
                path: root.to_path_buf(),
            });
        }
        Err(err) => return Err(SafetyError::Io(err)),
    };

    let ft = root_meta.file_type();
    if ft.is_symlink() {
        return Err(SafetyError::EmptySelection);
    }
    if ft.is_file() {
        return scan_single_root_file(root, &root_meta, opts);
    }
    if !ft.is_dir() {
        return Err(SafetyError::EmptySelection);
    }

    scan_directory_tree(root, &root_meta, opts)
}

fn scan_single_root_file(
    root: &Path,
    root_meta: &fs::Metadata,
    opts: &ScanOptions,
) -> Result<ScanReport, SafetyError> {
    let file_name = root.file_name().ok_or_else(|| {
        SafetyError::InvalidPath("root file has no file name component".to_owned())
    })?;
    check_component_limit(root, file_name)?;
    if let Some(skip) = verify_file_readable(root, opts.strict_permissions)? {
        let _ = skip;
        return Err(SafetyError::EmptySelection);
    }
    Ok(ScanReport {
        files: vec![ScannedFile {
            rel_path: PathBuf::from(file_name),
            abs_path: root.to_path_buf(),
            size: root_meta.len(),
            is_dir: false,
        }],
        skipped: Vec::new(),
    })
}

type StackFrame = (PathBuf, PathBuf, usize, Vec<(PathBuf, ArcIgnore)>);

fn scan_directory_tree(
    root: &Path,
    root_meta: &fs::Metadata,
    opts: &ScanOptions,
) -> Result<ScanReport, SafetyError> {
    let mut visited = DirVisitTracker::default();
    if opts.follow_symlinks {
        let _ = visited.mark_visited(root, root_meta);
    }

    let mut results = Vec::new();
    let mut skipped = Vec::new();
    let initial_ignores = load_child_ignores(root, Path::new(""), Vec::new(), opts)?;
    let mut stack: Vec<StackFrame> =
        vec![(root.to_path_buf(), PathBuf::new(), 0usize, initial_ignores)];

    while let Some((abs_dir, rel_dir, depth, ignores)) = stack.pop() {
        let Some(dir_entries) = read_sorted_dir_entries(&abs_dir, opts, &mut skipped)? else {
            continue;
        };

        let mut kept_children = 0usize;
        for entry in dir_entries {
            if process_dir_entry(
                &entry,
                &rel_dir,
                depth,
                &ignores,
                opts,
                &mut visited,
                &mut stack,
                &mut results,
                &mut skipped,
            )? {
                kept_children = kept_children.saturating_add(1);
            }
        }

        if !rel_dir.as_os_str().is_empty() && kept_children == 0 {
            results.push(ScannedFile {
                rel_path: rel_dir,
                abs_path: abs_dir,
                size: 0,
                is_dir: true,
            });
        }
    }

    if !results.iter().any(|entry| !entry.is_dir) {
        return Err(SafetyError::EmptySelection);
    }

    results.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    skipped.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(ScanReport {
        files: results,
        skipped,
    })
}

#[allow(clippy::too_many_arguments)]
fn process_dir_entry(
    entry: &fs::DirEntry,
    rel_dir: &Path,
    depth: usize,
    ignores: &[(PathBuf, ArcIgnore)],
    opts: &ScanOptions,
    visited: &mut DirVisitTracker,
    stack: &mut Vec<StackFrame>,
    results: &mut Vec<ScannedFile>,
    skipped: &mut Vec<SkippedEntry>,
) -> Result<bool, SafetyError> {
    let name = entry.file_name();
    let child_abs = entry.path();
    let child_rel = if rel_dir.as_os_str().is_empty() {
        PathBuf::from(&name)
    } else {
        rel_dir.join(&name)
    };

    let Some(meta) = resolve_child_metadata(&child_abs, opts, skipped)? else {
        return Ok(false);
    };
    let child_ft = meta.file_type();

    if child_ft.is_symlink() {
        skipped.push(SkippedEntry {
            path: child_abs,
            reason: "symlink skipped (follow_symlinks=false)".to_owned(),
        });
        return Ok(false);
    }

    if opts.respect_arcignore && is_ignored_by_stack(ignores, &child_rel, child_ft.is_dir()) {
        skipped.push(SkippedEntry {
            path: child_abs,
            reason: "ignored by .arcignore".to_owned(),
        });
        return Ok(false);
    }

    if child_ft.is_dir() {
        let next_depth = depth.saturating_add(1);
        if next_depth > opts.max_depth {
            return Err(SafetyError::PathTooDeep {
                path: child_abs,
                depth: next_depth,
                max_depth: opts.max_depth,
            });
        }
        if opts.follow_symlinks && !visited.mark_visited(&child_abs, &meta) {
            skipped.push(SkippedEntry {
                path: child_abs,
                reason: "symlink loop detected".to_owned(),
            });
            return Ok(false);
        }
        check_component_limit(&child_abs, &name)?;
        check_path_limits(&child_abs)?;
        let child_ignores = load_child_ignores(&child_abs, &child_rel, ignores.to_vec(), opts)?;
        stack.push((child_abs, child_rel, next_depth, child_ignores));
        return Ok(true);
    }

    if child_ft.is_file() {
        check_component_limit(&child_abs, &name)?;
        check_path_limits(&child_abs)?;
        if let Some(skip_entry) = verify_file_readable(&child_abs, opts.strict_permissions)? {
            skipped.push(skip_entry);
            return Ok(false);
        }
        results.push(ScannedFile {
            rel_path: child_rel,
            abs_path: child_abs,
            size: meta.len(),
            is_dir: false,
        });
        return Ok(true);
    }

    skipped.push(SkippedEntry {
        path: child_abs,
        reason: "special file skipped".to_owned(),
    });
    Ok(false)
}

fn stat_entry(path: &Path, follow_symlinks: bool) -> io::Result<fs::Metadata> {
    if follow_symlinks {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    }
}

fn read_sorted_dir_entries(
    abs_dir: &Path,
    opts: &ScanOptions,
    skipped: &mut Vec<SkippedEntry>,
) -> Result<Option<Vec<fs::DirEntry>>, SafetyError> {
    let read_dir = match fs::read_dir(abs_dir) {
        Ok(rd) => rd,
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            if opts.strict_permissions {
                return Err(SafetyError::PermissionDenied {
                    path: abs_dir.to_path_buf(),
                });
            }
            skipped.push(SkippedEntry {
                path: abs_dir.to_path_buf(),
                reason: format!("permission denied: {err}"),
            });
            return Ok(None);
        }
        Err(err) => return Err(SafetyError::Io(err)),
    };

    let mut dir_entries = Vec::new();
    for entry_res in read_dir {
        match entry_res {
            Ok(entry) => dir_entries.push(entry),
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                if opts.strict_permissions {
                    return Err(SafetyError::PermissionDenied {
                        path: abs_dir.to_path_buf(),
                    });
                }
                skipped.push(SkippedEntry {
                    path: abs_dir.to_path_buf(),
                    reason: format!("permission denied: {err}"),
                });
            }
            Err(err) => return Err(SafetyError::Io(err)),
        }
    }
    dir_entries.sort_by_key(fs::DirEntry::file_name);
    Ok(Some(dir_entries))
}

fn resolve_child_metadata(
    child_abs: &Path,
    opts: &ScanOptions,
    skipped: &mut Vec<SkippedEntry>,
) -> Result<Option<fs::Metadata>, SafetyError> {
    match stat_entry(child_abs, opts.follow_symlinks) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            if opts.strict_permissions {
                return Err(SafetyError::PermissionDenied {
                    path: child_abs.to_path_buf(),
                });
            }
            skipped.push(SkippedEntry {
                path: child_abs.to_path_buf(),
                reason: format!("permission denied: {err}"),
            });
            Ok(None)
        }
        Err(err) if opts.follow_symlinks => {
            skipped.push(SkippedEntry {
                path: child_abs.to_path_buf(),
                reason: format!("unresolvable symlink: {err}"),
            });
            Ok(None)
        }
        Err(err) => Err(SafetyError::Io(err)),
    }
}

fn verify_file_readable(
    path: &Path,
    strict_permissions: bool,
) -> Result<Option<SkippedEntry>, SafetyError> {
    match File::open(path) {
        Ok(_file) => Ok(None),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            if strict_permissions {
                Err(SafetyError::PermissionDenied {
                    path: path.to_path_buf(),
                })
            } else {
                Ok(Some(SkippedEntry {
                    path: path.to_path_buf(),
                    reason: format!("permission denied: {err}"),
                }))
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Some(SkippedEntry {
            path: path.to_path_buf(),
            reason: "file disappeared during scan".to_owned(),
        })),
        Err(err) => Err(SafetyError::Io(err)),
    }
}

fn load_child_ignores(
    abs_dir: &Path,
    rel_dir: &Path,
    mut parent_ignores: Vec<(PathBuf, ArcIgnore)>,
    opts: &ScanOptions,
) -> Result<Vec<(PathBuf, ArcIgnore)>, SafetyError> {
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

fn is_ignored_by_stack(ignores: &[(PathBuf, ArcIgnore)], rel_path: &Path, is_dir: bool) -> bool {
    for (prefix, ignore) in ignores {
        let sub_rel = if prefix.as_os_str().is_empty() {
            Some(rel_path)
        } else {
            rel_path.strip_prefix(prefix).ok()
        };
        if let Some(rel) = sub_rel
            && ignore.is_ignored(rel, is_dir)
        {
            return true;
        }
    }
    false
}

fn is_root_or_home(root: &Path) -> bool {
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

#[derive(Default)]
struct DirVisitTracker {
    #[cfg(unix)]
    seen: HashSet<(u64, u64)>,
    #[cfg(not(unix))]
    seen: HashSet<PathBuf>,
}

impl DirVisitTracker {
    fn mark_visited(&mut self, path: &Path, meta: &fs::Metadata) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let _ = path;
            self.seen.insert((meta.dev(), meta.ino()))
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            let key = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            self.seen.insert(key)
        }
    }
}
