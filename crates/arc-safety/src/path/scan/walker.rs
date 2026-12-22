//! Iterative directory-tree walker and single-file scanner.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use super::guard::AncestorSet;
use super::ignore_stack::{IgnoreStack, is_ignored_by_stack, load_child_ignores};
use super::{ScanOptions, ScanReport, SkippedEntry};
use crate::error::SafetyError;
use crate::path::{ScannedFile, check_component_limit, check_path_limits};

struct StackFrame {
    abs_dir: PathBuf,
    rel_dir: PathBuf,
    depth: usize,
    ignores: IgnoreStack,
    ancestors: AncestorSet,
}

enum ChildOutcome {
    Kept,
    Skipped,
    SkippedUnreadable,
}

struct ScanContext<'a> {
    opts: &'a ScanOptions,
    stack: Vec<StackFrame>,
    results: Vec<ScannedFile>,
    skipped: Vec<SkippedEntry>,
}

pub(super) fn stat_entry(path: &Path, follow_symlinks: bool) -> io::Result<fs::Metadata> {
    if follow_symlinks {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    }
}

pub(super) fn scan_single_root_file(
    root: &Path,
    root_meta: &fs::Metadata,
) -> Result<ScanReport, SafetyError> {
    let file_name = root.file_name().ok_or_else(|| {
        SafetyError::InvalidPath("root file has no file name component".to_owned())
    })?;
    check_component_limit(root, file_name)?;
    match File::open(root) {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            return Err(SafetyError::PermissionDenied {
                path: root.to_path_buf(),
            });
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SafetyError::PathNotFound {
                path: root.to_path_buf(),
            });
        }
        Err(err) => return Err(SafetyError::Io(err)),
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

pub(super) fn scan_directory_tree(
    root: &Path,
    root_meta: &fs::Metadata,
    opts: &ScanOptions,
) -> Result<ScanReport, SafetyError> {
    let initial_ignores = load_child_ignores(root, Path::new(""), Vec::new(), opts)?;
    let initial_ancestors = if opts.follow_symlinks {
        AncestorSet::with_root(root, root_meta)
    } else {
        AncestorSet::default()
    };

    let mut ctx = ScanContext {
        opts,
        stack: vec![StackFrame {
            abs_dir: root.to_path_buf(),
            rel_dir: PathBuf::new(),
            depth: 0,
            ignores: initial_ignores,
            ancestors: initial_ancestors,
        }],
        results: Vec::new(),
        skipped: Vec::new(),
    };

    while let Some(frame) = ctx.stack.pop() {
        let Some((dir_entries, mut had_unreadable)) =
            ctx.read_sorted_dir_entries(&frame.abs_dir)?
        else {
            continue;
        };

        let mut kept_children = 0usize;
        for entry in &dir_entries {
            match ctx.process_dir_entry(entry, &frame)? {
                ChildOutcome::Kept => {
                    kept_children = kept_children.saturating_add(1);
                }
                ChildOutcome::Skipped => {}
                ChildOutcome::SkippedUnreadable => {
                    had_unreadable = true;
                }
            }
        }

        if !frame.rel_dir.as_os_str().is_empty() && kept_children == 0 && !had_unreadable {
            ctx.results.push(ScannedFile {
                rel_path: frame.rel_dir,
                abs_path: frame.abs_dir,
                size: 0,
                is_dir: true,
            });
        }
    }

    if !ctx.results.iter().any(|entry| !entry.is_dir) {
        return Err(SafetyError::EmptySelection);
    }

    ctx.results.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    ctx.skipped.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(ScanReport {
        files: ctx.results,
        skipped: ctx.skipped,
    })
}

impl ScanContext<'_> {
    fn process_dir_entry(
        &mut self,
        entry: &fs::DirEntry,
        frame: &StackFrame,
    ) -> Result<ChildOutcome, SafetyError> {
        let name = entry.file_name();
        let child_abs = entry.path();
        let child_rel = if frame.rel_dir.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            frame.rel_dir.join(&name)
        };

        let meta = match self.resolve_child_metadata(&child_abs)? {
            ChildMeta::Ok(meta) => meta,
            ChildMeta::Skipped => return Ok(ChildOutcome::Skipped),
            ChildMeta::SkippedUnreadable => return Ok(ChildOutcome::SkippedUnreadable),
        };
        let child_ft = meta.file_type();

        if child_ft.is_symlink() {
            self.skipped.push(SkippedEntry {
                path: child_abs,
                reason: "symlink skipped (follow_symlinks=false)".to_owned(),
            });
            return Ok(ChildOutcome::Skipped);
        }

        if self.opts.respect_arcignore
            && is_ignored_by_stack(&frame.ignores, &child_rel, child_ft.is_dir())
        {
            self.skipped.push(SkippedEntry {
                path: child_abs,
                reason: "ignored by .arcignore".to_owned(),
            });
            return Ok(ChildOutcome::Skipped);
        }

        if child_ft.is_dir() {
            return self.enqueue_child_dir(child_abs, child_rel, &name, &meta, frame);
        }

        if child_ft.is_file() {
            check_component_limit(&child_abs, &name)?;
            check_path_limits(&child_abs)?;
            match verify_file_readable(&child_abs, self.opts.strict_permissions)? {
                ReadableCheck::Readable => {}
                ReadableCheck::SkippedUnreadable(skip) => {
                    self.skipped.push(skip);
                    return Ok(ChildOutcome::SkippedUnreadable);
                }
                ReadableCheck::SkippedVanished(skip) => {
                    self.skipped.push(skip);
                    return Ok(ChildOutcome::Skipped);
                }
            }
            self.results.push(ScannedFile {
                rel_path: child_rel,
                abs_path: child_abs,
                size: meta.len(),
                is_dir: false,
            });
            return Ok(ChildOutcome::Kept);
        }

        self.skipped.push(SkippedEntry {
            path: child_abs,
            reason: "special file skipped".to_owned(),
        });
        Ok(ChildOutcome::Skipped)
    }

    fn enqueue_child_dir(
        &mut self,
        child_abs: PathBuf,
        child_rel: PathBuf,
        name: &std::ffi::OsStr,
        meta: &fs::Metadata,
        frame: &StackFrame,
    ) -> Result<ChildOutcome, SafetyError> {
        let next_depth = frame.depth.saturating_add(1);
        if next_depth > self.opts.max_depth {
            return Err(SafetyError::PathTooDeep {
                path: child_abs,
                depth: next_depth,
                max_depth: self.opts.max_depth,
            });
        }

        let next_ancestors = if self.opts.follow_symlinks {
            let Some(next) = frame.ancestors.push_child(&child_abs, meta) else {
                self.skipped.push(SkippedEntry {
                    path: child_abs,
                    reason: "symlink loop detected".to_owned(),
                });
                return Ok(ChildOutcome::Skipped);
            };
            next
        } else {
            AncestorSet::default()
        };

        check_component_limit(&child_abs, name)?;
        check_path_limits(&child_abs)?;
        let child_ignores =
            load_child_ignores(&child_abs, &child_rel, frame.ignores.clone(), self.opts)?;
        self.stack.push(StackFrame {
            abs_dir: child_abs,
            rel_dir: child_rel,
            depth: next_depth,
            ignores: child_ignores,
            ancestors: next_ancestors,
        });
        Ok(ChildOutcome::Kept)
    }

    fn read_sorted_dir_entries(
        &mut self,
        abs_dir: &Path,
    ) -> Result<Option<(Vec<fs::DirEntry>, bool)>, SafetyError> {
        let read_dir = match fs::read_dir(abs_dir) {
            Ok(rd) => rd,
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                if self.opts.strict_permissions {
                    return Err(SafetyError::PermissionDenied {
                        path: abs_dir.to_path_buf(),
                    });
                }
                self.skipped.push(SkippedEntry {
                    path: abs_dir.to_path_buf(),
                    reason: format!("permission denied: {err}"),
                });
                return Ok(None);
            }
            Err(err) => return Err(SafetyError::Io(err)),
        };

        let mut dir_entries = Vec::new();
        let mut had_unreadable = false;
        for entry_res in read_dir {
            match entry_res {
                Ok(entry) => dir_entries.push(entry),
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                    if self.opts.strict_permissions {
                        return Err(SafetyError::PermissionDenied {
                            path: abs_dir.to_path_buf(),
                        });
                    }
                    had_unreadable = true;
                    self.skipped.push(SkippedEntry {
                        path: abs_dir.to_path_buf(),
                        reason: format!("permission denied: {err}"),
                    });
                }
                Err(err) => return Err(SafetyError::Io(err)),
            }
        }
        dir_entries.sort_by_key(fs::DirEntry::file_name);
        Ok(Some((dir_entries, had_unreadable)))
    }

    fn resolve_child_metadata(&mut self, child_abs: &Path) -> Result<ChildMeta, SafetyError> {
        match stat_entry(child_abs, self.opts.follow_symlinks) {
            Ok(meta) => Ok(ChildMeta::Ok(meta)),
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                if self.opts.strict_permissions {
                    return Err(SafetyError::PermissionDenied {
                        path: child_abs.to_path_buf(),
                    });
                }
                self.skipped.push(SkippedEntry {
                    path: child_abs.to_path_buf(),
                    reason: format!("permission denied: {err}"),
                });
                Ok(ChildMeta::SkippedUnreadable)
            }
            Err(err) if self.opts.follow_symlinks => {
                self.skipped.push(SkippedEntry {
                    path: child_abs.to_path_buf(),
                    reason: format!("unresolvable symlink: {err}"),
                });
                Ok(ChildMeta::Skipped)
            }
            Err(err) => Err(SafetyError::Io(err)),
        }
    }
}

enum ChildMeta {
    Ok(fs::Metadata),
    Skipped,
    SkippedUnreadable,
}

enum ReadableCheck {
    Readable,
    SkippedUnreadable(SkippedEntry),
    SkippedVanished(SkippedEntry),
}

fn verify_file_readable(
    path: &Path,
    strict_permissions: bool,
) -> Result<ReadableCheck, SafetyError> {
    match File::open(path) {
        Ok(_file) => Ok(ReadableCheck::Readable),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            if strict_permissions {
                Err(SafetyError::PermissionDenied {
                    path: path.to_path_buf(),
                })
            } else {
                Ok(ReadableCheck::SkippedUnreadable(SkippedEntry {
                    path: path.to_path_buf(),
                    reason: format!("permission denied: {err}"),
                }))
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            Ok(ReadableCheck::SkippedVanished(SkippedEntry {
                path: path.to_path_buf(),
                reason: "file disappeared during scan".to_owned(),
            }))
        }
        Err(err) => Err(SafetyError::Io(err)),
    }
}
