#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs::{self, File};
use std::path::PathBuf;

use arc_safety::{SafetyError, scan_sender_path};
use tempfile::TempDir;

#[test]
fn b01_missing_path_returns_clear_error() {
    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("does-not-exist");
    let err = scan_sender_path(&missing).unwrap_err();
    assert!(matches!(err, SafetyError::PathNotFound { .. }));
}

#[test]
fn b02_b03_b04_empty_files_empty_dirs_and_zero_file_selection() {
    let dir = TempDir::new().unwrap();

    // B04: completely empty root directory -> EmptySelection
    let err = scan_sender_path(dir.path()).unwrap_err();
    assert!(matches!(err, SafetyError::EmptySelection));

    // B04: directory containing only an empty subdirectory -> still 0 files -> EmptySelection
    let empty_sub = dir.path().join("empty_sub");
    fs::create_dir(&empty_sub).unwrap();
    let err = scan_sender_path(dir.path()).unwrap_err();
    assert!(matches!(err, SafetyError::EmptySelection));

    // B02 + B03: add a 0-byte regular file alongside the empty subdir
    let zero_file = dir.path().join("zero.bin");
    File::create(&zero_file).unwrap();

    let entries = scan_sender_path(dir.path()).unwrap();
    assert_eq!(entries.len(), 2);

    assert_eq!(entries[0].rel_path, PathBuf::from("empty_sub"));
    assert!(entries[0].is_dir);
    assert_eq!(entries[0].size, 0);

    assert_eq!(entries[1].rel_path, PathBuf::from("zero.bin"));
    assert!(!entries[1].is_dir);
    assert_eq!(entries[1].size, 0);

    // Single 0-byte file as root also succeeds (B02)
    let single = scan_sender_path(&zero_file).unwrap();
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].size, 0);
    assert!(!single[0].is_dir);
}

#[test]
fn b05_file_larger_than_4_gib_reports_u64_size() {
    let dir = TempDir::new().unwrap();
    let big_path = dir.path().join("sparse_5gib.bin");
    let big_size: u64 = (1u64 << 32) + 1_048_576;

    let file = File::create(&big_path).unwrap();
    file.set_len(big_size).unwrap();
    drop(file);

    let entries = scan_sender_path(&big_path).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].size, big_size);
    assert!(entries[0].size > u64::from(u32::MAX));
}
