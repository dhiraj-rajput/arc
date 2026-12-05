#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};

#[cfg(unix)]
use arc_safety::{AtomicReceiverFile, SafetyError};
#[cfg(unix)]
use tempfile::TempDir;

#[cfg(unix)]
#[test]
fn c18_planted_symlink_at_destination_or_tmp_is_refused() {
    let outer = TempDir::new().unwrap();
    let dest_dir = outer.path().join("recv");
    fs::create_dir(&dest_dir).unwrap();

    let victim = outer.path().join("victim.txt");
    fs::write(&victim, b"original").unwrap();

    let planted = dest_dir.join("payload.txt");
    symlink(&victim, &planted).unwrap();

    let data = b"overwritten";
    let hash = *blake3::hash(data).as_bytes();

    // Refused upfront at create()
    let err =
        AtomicReceiverFile::create(&planted, u64::try_from(data.len()).unwrap(), hash, |_| {
            Ok(1_000_000)
        })
        .unwrap_err();
    assert!(matches!(err, SafetyError::SymlinkAtDestination { .. }));
    assert_eq!(fs::read(&victim).unwrap(), b"original");

    // Also refused if a symlink is planted at destination AFTER create() before commit()
    let race_dest = dest_dir.join("race.txt");
    let mut writer =
        AtomicReceiverFile::create(&race_dest, u64::try_from(data.len()).unwrap(), hash, |_| {
            Ok(1_000_000)
        })
        .unwrap();
    writer.write_chunk(data).unwrap();
    symlink(&victim, &race_dest).unwrap();

    let err = writer.commit().unwrap_err();
    assert!(matches!(err, SafetyError::SymlinkAtDestination { .. }));
    assert_eq!(fs::read(&victim).unwrap(), b"original");

    // Also refused if .arc-tmp itself is a symlink
    let tmp_link_dir = outer.path().join("recv2");
    fs::create_dir(&tmp_link_dir).unwrap();
    symlink(outer.path(), tmp_link_dir.join(".arc-tmp")).unwrap();
    let err = AtomicReceiverFile::create(
        &tmp_link_dir.join("x.txt"),
        u64::try_from(data.len()).unwrap(),
        hash,
        |_| Ok(1_000_000),
    )
    .unwrap_err();
    assert!(matches!(err, SafetyError::SymlinkAtDestination { .. }));
}

#[cfg(unix)]
#[test]
fn c22_received_file_strips_executable_bits() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("script.sh");
    let data = b"#!/bin/sh\necho hi\n";
    let hash = *blake3::hash(data).as_bytes();

    let mut writer =
        AtomicReceiverFile::create(&dest, u64::try_from(data.len()).unwrap(), hash, |_| {
            Ok(1_000_000)
        })
        .unwrap();
    writer.write_chunk(data).unwrap();
    let final_path = writer.commit().unwrap();

    let mode = fs::metadata(&final_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode & 0o111, 0, "executable bits must be cleared: {mode:o}");
    assert_eq!(mode, 0o600);
}
