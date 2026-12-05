#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(unix)]
use std::fs::{self, File};
#[cfg(unix)]
use std::os::unix::fs::symlink;
#[cfg(unix)]
use std::os::unix::net::UnixListener;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::process::Command;

#[cfg(unix)]
use arc_safety::{SafetyError, scan_sender_path};
#[cfg(unix)]
use tempfile::TempDir;

#[cfg(unix)]
#[test]
fn b07_symlinks_and_loops_are_skipped_without_following() {
    let outer = TempDir::new().unwrap();
    let root = outer.path().join("share");
    fs::create_dir(&root).unwrap();

    let outside_secret = outer.path().join("secret.txt");
    fs::write(&outside_secret, b"top-secret").unwrap();

    // Symlink to outside file, symlink loop to root, symlink to dir
    symlink(&outside_secret, root.join("leak.txt")).unwrap();
    symlink(&root, root.join("loop_dir")).unwrap();

    // Only symlinks inside root -> EmptySelection
    let err = scan_sender_path(&root).unwrap_err();
    assert!(matches!(err, SafetyError::EmptySelection));

    // Add one real file -> only the real file is returned
    File::create(root.join("real.txt")).unwrap();
    let scanned = scan_sender_path(&root).unwrap();
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].rel_path, PathBuf::from("real.txt"));
}

#[cfg(unix)]
#[test]
fn b09_fifo_and_unix_socket_skipped_without_opening() {
    let dir = TempDir::new().unwrap();
    let fifo_path = dir.path().join("blocking.fifo");
    let sock_path = dir.path().join("daemon.sock");

    let status = Command::new("mkfifo")
        .arg(&fifo_path)
        .status()
        .expect("mkfifo should exist on Unix");
    assert!(status.success());

    let _listener = UnixListener::bind(&sock_path).unwrap();

    // With only FIFO + socket -> EmptySelection (and critically: does not hang opening FIFO)
    let err = scan_sender_path(dir.path()).unwrap_err();
    assert!(matches!(err, SafetyError::EmptySelection));

    // Add a regular file alongside FIFO and socket
    fs::write(dir.path().join("ok.txt"), b"hello").unwrap();
    let scanned = scan_sender_path(dir.path()).unwrap();
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].rel_path, PathBuf::from("ok.txt"));
    assert_eq!(scanned[0].size, 5);
}
