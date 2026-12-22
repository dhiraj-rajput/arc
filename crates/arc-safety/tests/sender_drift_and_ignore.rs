#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Sender drift detection, `.arcignore` rules, symlink loop detection, permissions, depth limits,
//! and root/`$HOME` safeguards (Catalog: `B07`, `B10`, `B11`–`B13`, `B21`, `B22`, `B23`, `D13`).

use std::fs;
#[cfg(unix)]
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use arc_safety::{
    ArcIgnore, FileFingerprint, SafetyError, ScanOptions, scan_sender_path_with_opts,
    snapshot_file, verify_unchanged,
};
use tempfile::TempDir;

#[cfg(unix)]
#[test]
fn b07_follow_symlinks_detects_loops_and_skips_by_default() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new().unwrap();
    let root = dir.path().join("share");
    let sub = root.join("sub");
    fs::create_dir_all(&sub).unwrap();
    fs::write(root.join("top.txt"), b"top").unwrap();
    fs::write(sub.join("nested.txt"), b"nested").unwrap();

    // Cyclic symlink: sub/back -> root
    symlink(&root, sub.join("back")).unwrap();

    // Default follow_symlinks=false skips the symlink and lists it in skipped.
    let default_report = scan_sender_path_with_opts(&root, &ScanOptions::default()).unwrap();
    assert_eq!(default_report.files.len(), 2);
    assert!(
        default_report
            .skipped
            .iter()
            .any(|s| s.path == sub.join("back") && s.reason.contains("symlink"))
    );

    // follow_symlinks=true detects the (dev, ino) loop without hanging or recursing infinitely.
    let follow_opts = ScanOptions {
        follow_symlinks: true,
        ..ScanOptions::default()
    };
    let follow_report = scan_sender_path_with_opts(&root, &follow_opts).unwrap();
    assert_eq!(follow_report.files.len(), 2);
    assert!(
        follow_report
            .skipped
            .iter()
            .any(|s| s.path == sub.join("back") && s.reason.contains("loop"))
    );
}

#[cfg(unix)]
#[test]
fn b10_unreadable_entries_skip_by_default_and_fail_in_strict_mode() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let ok_file = dir.path().join("readable.txt");
    let bad_file = dir.path().join("secret.txt");
    let bad_dir = dir.path().join("locked_dir");

    fs::write(&ok_file, b"ok").unwrap();
    fs::write(&bad_file, b"secret").unwrap();
    fs::create_dir(&bad_dir).unwrap();
    fs::write(bad_dir.join("inside.txt"), b"inside").unwrap();

    fs::set_permissions(&bad_file, fs::Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(&bad_dir, fs::Permissions::from_mode(0o000)).unwrap();

    // If running as root (uid 0), kernel bypasses DAC permissions; skip DAC-only assertions.
    let running_as_privileged = File::open(&bad_file).is_ok();
    if !running_as_privileged {
        let report = scan_sender_path_with_opts(dir.path(), &ScanOptions::default()).unwrap();
        assert_eq!(report.files.len(), 1);
        assert_eq!(report.files[0].rel_path, PathBuf::from("readable.txt"));
        assert!(report.skipped.iter().any(|s| s.path == bad_file));
        assert!(report.skipped.iter().any(|s| s.path == bad_dir));

        let strict = ScanOptions {
            strict_permissions: true,
            ..ScanOptions::default()
        };
        let err = scan_sender_path_with_opts(dir.path(), &strict).unwrap_err();
        assert!(matches!(err, SafetyError::PermissionDenied { .. }));
    }

    // Restore permissions so TempDir cleans up cleanly.
    fs::set_permissions(&bad_file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&bad_dir, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn b11_b12_b13_d13_drift_snapshot_detects_changes_and_deletion() {
    let dir = TempDir::new().unwrap();
    let file_path = dir.path().join("data.bin");
    fs::write(&file_path, b"initial payload").unwrap();

    let fp = snapshot_file(&file_path).unwrap();
    verify_unchanged(&file_path, &fp).unwrap();

    // B11 / B12 / D13: content/size change detected by verify_unchanged.
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(&file_path)
        .unwrap();
    f.write_all(b"!").unwrap();
    drop(f);
    let err = verify_unchanged(&file_path, &fp).unwrap_err();
    assert!(matches!(err, SafetyError::SourceChanged { .. }));

    // Drift on mtime or inode alone also triggers SourceChanged.
    let current = snapshot_file(&file_path).unwrap();
    let drifted_mtime = FileFingerprint {
        mtime_ns: current.mtime_ns.saturating_sub(1),
        ..current
    };
    assert!(matches!(
        verify_unchanged(&file_path, &drifted_mtime),
        Err(SafetyError::SourceChanged { .. })
    ));

    let drifted_inode = FileFingerprint {
        inode: current.inode ^ 1,
        ..current
    };
    assert!(matches!(
        verify_unchanged(&file_path, &drifted_inode),
        Err(SafetyError::SourceChanged { .. })
    ));

    // B13: deletion returns SourceDeleted.
    fs::remove_file(&file_path).unwrap();
    assert!(matches!(
        verify_unchanged(&file_path, &current),
        Err(SafetyError::SourceDeleted { .. })
    ));
}

#[test]
fn b21_max_depth_enforced_and_500_levels_supported() {
    let dir = TempDir::new().unwrap();
    // macOS kernel PATH_MAX is 1024 bytes, so 500 nested `a/` segments (1000+ bytes) hits
    // ENAMETOOLONG before the scanner even runs; exercise 300/301 levels on macOS and 500/501 elsewhere.
    #[cfg(target_os = "macos")]
    let target_depth: usize = 300;
    #[cfg(not(target_os = "macos"))]
    let target_depth: usize = 500;

    let mut deep = dir.path().to_path_buf();
    for _ in 0..target_depth {
        deep.push("a");
    }
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("leaf.bin"), b"deep").unwrap();

    let limit_opts = ScanOptions {
        max_depth: target_depth,
        ..ScanOptions::default()
    };
    let report = scan_sender_path_with_opts(dir.path(), &limit_opts).unwrap();
    assert_eq!(report.files.iter().filter(|f| !f.is_dir).count(), 1);

    // Lower max_depth triggers clear PathTooDeep error.
    let shallow_opts = ScanOptions {
        max_depth: 10,
        ..ScanOptions::default()
    };
    let err = scan_sender_path_with_opts(dir.path(), &shallow_opts).unwrap_err();
    assert!(matches!(
        err,
        SafetyError::PathTooDeep {
            depth: 11,
            max_depth: 10,
            ..
        }
    ));

    // One level past max_depth triggers PathTooDeep.
    let too_deep = deep.join("b");
    fs::create_dir(&too_deep).unwrap();
    fs::write(too_deep.join("too_deep.bin"), b"x").unwrap();
    let err = scan_sender_path_with_opts(dir.path(), &limit_opts).unwrap_err();
    assert!(matches!(
        err,
        SafetyError::PathTooDeep {
            depth,
            max_depth,
            ..
        } if depth == target_depth.saturating_add(1) && max_depth == target_depth
    ));
}

#[test]
fn b22_arcignore_rules_and_scan_filtering() {
    let rules = ArcIgnore::parse(
        "# comment line\r\n\r\n*.log\r\n!important.log\r\nbuild/\r\n/root_only.tmp\r\ndocs/**/draft?.md\r\n",
    );

    assert!(rules.is_ignored(Path::new("app.log"), false));
    assert!(rules.is_ignored(Path::new("nested/debug.log"), false));
    assert!(!rules.is_ignored(Path::new("important.log"), false));
    assert!(!rules.is_ignored(Path::new("nested/important.log"), false));

    // Trailing `/` only matches directories (and their descendants).
    assert!(rules.is_ignored(Path::new("build"), true));
    assert!(rules.is_ignored(Path::new("build/out.o"), false));
    assert!(!rules.is_ignored(Path::new("build"), false));

    // Anchored `/root_only.tmp` only matches at root.
    assert!(rules.is_ignored(Path::new("root_only.tmp"), false));
    assert!(!rules.is_ignored(Path::new("sub/root_only.tmp"), false));

    // `**` and `?` globs.
    assert!(rules.is_ignored(Path::new("docs/draft1.md"), false));
    assert!(rules.is_ignored(Path::new("docs/v2/draftA.md"), false));
    assert!(!rules.is_ignored(Path::new("docs/v2/draft10.md"), false));

    // Integration with scan_sender_path_with_opts.
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join(".arcignore"),
        "# Ignore logs & build dir\r\n*.log\r\n!keep.log\r\nbuild/\r\n",
    )
    .unwrap();
    fs::write(dir.path().join("keep.txt"), b"keep").unwrap();
    fs::write(dir.path().join("keep.log"), b"important").unwrap();
    fs::write(dir.path().join("drop.log"), b"noisy").unwrap();
    fs::create_dir(dir.path().join("build")).unwrap();
    fs::write(dir.path().join("build/artifact.bin"), b"bin").unwrap();

    let report = scan_sender_path_with_opts(dir.path(), &ScanOptions::default()).unwrap();
    let kept_rels: Vec<PathBuf> = report.files.into_iter().map(|f| f.rel_path).collect();
    assert!(kept_rels.contains(&PathBuf::from("keep.txt")));
    assert!(kept_rels.contains(&PathBuf::from("keep.log")));
    assert!(!kept_rels.contains(&PathBuf::from("drop.log")));
    assert!(!kept_rels.contains(&PathBuf::from("build/artifact.bin")));
    assert!(
        report
            .skipped
            .iter()
            .any(|s| s.path.ends_with("drop.log") && s.reason.contains(".arcignore"))
    );
}

#[test]
fn b23_root_and_home_require_confirmation() {
    let root_path = if cfg!(windows) {
        PathBuf::from("C:\\")
    } else {
        PathBuf::from("/")
    };
    let err = scan_sender_path_with_opts(&root_path, &ScanOptions::default()).unwrap_err();
    assert!(matches!(
        err,
        SafetyError::RootOrHomeConfirmationRequired { .. }
    ));

    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
        && !home.is_empty()
    {
        let err =
            scan_sender_path_with_opts(Path::new(&home), &ScanOptions::default()).unwrap_err();
        assert!(matches!(
            err,
            SafetyError::RootOrHomeConfirmationRequired { .. }
        ));
    }
}

#[test]
fn b22_arcignore_escaping_and_empty_edges() {
    let empty = ArcIgnore::default();
    assert!(empty.is_empty());
    assert!(!empty.is_ignored(Path::new("file.txt"), false));

    let parsed_empty: ArcIgnore = "".parse().unwrap();
    assert!(parsed_empty.is_empty());

    let rules = ArcIgnore::parse("*.tmp   \nkeep\\ \n/\n///\ncache/**\nsub/exact.txt\n");
    assert!(rules.is_ignored(Path::new("scratch.tmp"), false));
    assert!(!rules.is_ignored(Path::new(""), false));
    assert!(rules.is_ignored(Path::new("keep "), false));
    assert!(!rules.is_ignored(Path::new("cache"), true));
    assert!(rules.is_ignored(Path::new("cache/sub/item.bin"), false));
    assert!(rules.is_ignored(Path::new("sub/exact.txt"), false));
    assert!(ArcIgnore::parse("**\n").is_ignored(Path::new("any/file.txt"), false));

    let dir = TempDir::new().unwrap();
    assert!(ArcIgnore::from_file(&dir.path().join("missing")).is_err());
    let ignore_path = dir.path().join(".arcignore");
    fs::write(&ignore_path, "*.bak\n").unwrap();
    let loaded = ArcIgnore::from_file(&ignore_path).unwrap();
    assert!(loaded.is_ignored(Path::new("old.bak"), false));
}

#[test]
fn b07_b10_scan_single_file_empty_dir_and_error_edges() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("bundle");
    let empty_sub = root.join("empty_sub");
    fs::create_dir_all(&empty_sub).unwrap();
    let single = root.join("one.bin");
    fs::write(&single, b"one").unwrap();
    fs::write(root.join(".arcignore"), "*.bin\n").unwrap();

    // Missing root returns PathNotFound; single file scan succeeds cleanly.
    assert!(matches!(
        scan_sender_path_with_opts(&dir.path().join("missing"), &ScanOptions::default()),
        Err(SafetyError::PathNotFound { .. })
    ));
    let single_report = scan_sender_path_with_opts(&single, &ScanOptions::default()).unwrap();
    assert_eq!(single_report.files.len(), 1);

    // `respect_arcignore: false` keeps `one.bin` and includes `empty_sub` as `is_dir: true`.
    let no_ignore = ScanOptions {
        respect_arcignore: false,
        ..ScanOptions::default()
    };
    let report = scan_sender_path_with_opts(&root, &no_ignore).unwrap();
    assert!(
        report
            .files
            .iter()
            .any(|f| f.rel_path == Path::new("one.bin"))
    );
    assert!(
        report
            .files
            .iter()
            .any(|f| f.is_dir && f.rel_path == Path::new("empty_sub"))
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let sym_root = dir.path().join("sym_root");
        symlink(&root, &sym_root).unwrap();
        assert!(matches!(
            scan_sender_path_with_opts(&sym_root, &ScanOptions::default()),
            Err(SafetyError::EmptySelection)
        ));

        let broken = root.join("dangling");
        symlink(dir.path().join("nowhere"), &broken).unwrap();
        let locked = root.join("locked.txt");
        fs::write(&locked, b"secret").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let lenient = ScanOptions {
            follow_symlinks: true,
            respect_arcignore: false,
            strict_permissions: false,
            ..ScanOptions::default()
        };
        let skipped_res = scan_sender_path_with_opts(&root, &lenient).unwrap();
        assert!(skipped_res.skipped.iter().any(|s| s.path == broken));

        let strict = ScanOptions {
            strict_permissions: true,
            respect_arcignore: false,
            ..ScanOptions::default()
        };
        let perm_err = scan_sender_path_with_opts(&root, &strict);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(
            perm_err,
            Err(SafetyError::PermissionDenied { .. })
        ));
    }
}

#[test]
fn arcignore_escaped_wildcards_and_nested_negation() {
    // Escaped \* and \? must match literal '*' and '?' only, not arbitrary characters.
    let rules = ArcIgnore::parse("\\*.log\ndraft\\?.md\n");
    assert!(rules.is_ignored(Path::new("*.log"), false));
    assert!(!rules.is_ignored(Path::new("app.log"), false));
    assert!(rules.is_ignored(Path::new("draft?.md"), false));
    assert!(!rules.is_ignored(Path::new("draft1.md"), false));

    // Nested .arcignore in child directory can negate parent ignore rules.
    let dir = TempDir::new().unwrap();
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(dir.path().join(".arcignore"), "*.log\n").unwrap();
    fs::write(sub.join(".arcignore"), "!keep.log\n").unwrap();
    fs::write(dir.path().join("top.log"), b"top").unwrap();
    fs::write(sub.join("keep.log"), b"keep").unwrap();
    fs::write(sub.join("drop.log"), b"drop").unwrap();

    // Also verify non-UTF-8 bytes in a nested .arcignore do not abort scanning.
    let bin_dir = dir.path().join("latin1");
    fs::create_dir(&bin_dir).unwrap();
    fs::write(bin_dir.join(".arcignore"), b"# \xFF\xFE bad utf8\n*.tmp\n").unwrap();
    fs::write(bin_dir.join("ok.txt"), b"ok").unwrap();
    fs::write(bin_dir.join("skip.tmp"), b"skip").unwrap();

    let report = scan_sender_path_with_opts(dir.path(), &ScanOptions::default()).unwrap();
    let kept: Vec<PathBuf> = report.files.into_iter().map(|f| f.rel_path).collect();
    assert!(kept.contains(&PathBuf::from("sub/keep.log")));
    assert!(!kept.contains(&PathBuf::from("sub/drop.log")));
    assert!(!kept.contains(&PathBuf::from("top.log")));
    assert!(kept.contains(&PathBuf::from("latin1/ok.txt")));
    assert!(!kept.contains(&PathBuf::from("latin1/skip.tmp")));
}

#[cfg(unix)]
#[test]
fn dag_symlinks_to_shared_dir_are_not_misclassified_as_loops() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new().unwrap();
    let root = dir.path().join("dag");
    let shared = root.join("shared");
    let branch_a = root.join("a");
    let branch_b = root.join("b");
    fs::create_dir_all(&shared).unwrap();
    fs::create_dir_all(&branch_a).unwrap();
    fs::create_dir_all(&branch_b).unwrap();
    fs::write(shared.join("item.txt"), b"hello").unwrap();

    symlink(&shared, branch_a.join("link")).unwrap();
    symlink(&shared, branch_b.join("link")).unwrap();

    let opts = ScanOptions {
        follow_symlinks: true,
        ..ScanOptions::default()
    };
    let report = scan_sender_path_with_opts(&root, &opts).unwrap();
    let kept: Vec<PathBuf> = report.files.into_iter().map(|f| f.rel_path).collect();
    assert!(kept.contains(&PathBuf::from("shared/item.txt")));
    assert!(kept.contains(&PathBuf::from("a/link/item.txt")));
    assert!(kept.contains(&PathBuf::from("b/link/item.txt")));
    assert!(
        !report.skipped.iter().any(|s| s.reason.contains("loop")),
        "DAG symlinks must not be rejected as loops: {:?}",
        report.skipped
    );
}
