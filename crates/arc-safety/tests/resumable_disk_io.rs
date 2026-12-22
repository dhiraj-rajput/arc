#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Resumable disk I/O, preallocation, partial corruption recovery, FAT32 limits and
//! reflink/dedup copy tests (Catalog: `C09`–`C12`, `C15`, `D04`–`D05`, `D17`–`D18`).

use std::fs::{self, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};

use arc_safety::{
    FAT32_MAX_FILE_SIZE, ResumableReceiverFile, SafetyError, atomic_rename_or_copy,
    check_fat32_limit, copy_or_reflink, is_disk_full_error, preallocate_file, validate_fat32_size,
};
use tempfile::TempDir;

#[test]
fn c09_c10_preallocate_and_disk_full_detection() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("prealloc.bin");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();

    preallocate_file(&file, 65_536).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 65_536);

    preallocate_file(&file, 0).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 0);

    assert!(is_disk_full_error(&io::Error::from(
        io::ErrorKind::StorageFull
    )));
    #[cfg(target_os = "linux")]
    {
        // Linux ENOSPC = 28, EDQUOT = 122
        assert!(is_disk_full_error(&io::Error::from_raw_os_error(28)));
        assert!(is_disk_full_error(&io::Error::from_raw_os_error(122)));
    }
    #[cfg(target_os = "macos")]
    {
        // macOS ENOSPC = 28, EDQUOT = 69
        assert!(is_disk_full_error(&io::Error::from_raw_os_error(28)));
        assert!(is_disk_full_error(&io::Error::from_raw_os_error(69)));
    }
    #[cfg(windows)]
    {
        // Windows ERROR_HANDLE_DISK_FULL = 39, ERROR_DISK_FULL = 112, ERROR_DISK_QUOTA_EXCEEDED = 1295
        assert!(is_disk_full_error(&io::Error::from_raw_os_error(39)));
        assert!(is_disk_full_error(&io::Error::from_raw_os_error(112)));
        assert!(is_disk_full_error(&io::Error::from_raw_os_error(1295)));
    }
}

#[test]
fn c11_d04_d05_resumable_partial_preserved_and_commit_verifies_full_hash() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("video.bin");

    let chunk0 = vec![0xAAu8; 4096];
    let chunk1 = vec![0xBBu8; 4096];
    let chunk2 = vec![0xCCu8; 1234];
    let mut full = Vec::new();
    full.extend_from_slice(&chunk0);
    full.extend_from_slice(&chunk1);
    full.extend_from_slice(&chunk2);

    let full_size = u64::try_from(full.len()).unwrap();
    let full_hash = *blake3::hash(&full).as_bytes();

    // Unrelated partial from another transfer must remain untouched (C11).
    let tmp_dir = dir.path().join(".arc-tmp");
    fs::create_dir(&tmp_dir).unwrap();
    let unrelated = tmp_dir.join("0000000000000000.partial");
    fs::write(&unrelated, b"keep me").unwrap();

    let partial_path = {
        let receiver =
            ResumableReceiverFile::open_or_create(&dest, full_size, full_hash, |_| Ok(1_000_000))
                .unwrap();

        // Populate partial file out-of-order, leaving chunk 0 zeroed.
        let mut raw = OpenOptions::new()
            .write(true)
            .open(receiver.temp_path())
            .unwrap();
        raw.seek(SeekFrom::Start(8192)).unwrap();
        raw.write_all(&chunk2).unwrap();
        raw.seek(SeekFrom::Start(4096)).unwrap();
        raw.write_all(&chunk1).unwrap();
        raw.sync_all().unwrap();

        receiver.sync_all().unwrap();
        receiver.temp_path().to_path_buf()
        // Drop without commit() -> partial file preserved for resume.
    };

    assert!(partial_path.exists());
    assert!(!dest.exists());

    // D05: corrupt 1 byte in chunk 1 on disk while paused -> commit must fail with HashMismatch.
    {
        let mut raw = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&partial_path)
            .unwrap();
        raw.seek(SeekFrom::Start(4100)).unwrap();
        raw.write_all(&[0x00]).unwrap();
        raw.sync_all().unwrap();
    }

    let corrupt_resumed =
        ResumableReceiverFile::open_or_create(&dest, full_size, full_hash, |_| Ok(1_000_000))
            .unwrap();
    assert!(matches!(
        corrupt_resumed.commit(),
        Err(SafetyError::HashMismatch { .. })
    ));

    // Resume again, repair chunk 1 and write chunk 0, then commit atomically.
    let resumed =
        ResumableReceiverFile::open_or_create(&dest, full_size, full_hash, |_| Ok(1_000_000))
            .unwrap();
    assert_eq!(resumed.expected_size(), full_size);
    assert_eq!(resumed.expected_hash(), &full_hash);
    assert_eq!(resumed.final_path(), dest);

    {
        let mut raw = OpenOptions::new()
            .write(true)
            .open(resumed.temp_path())
            .unwrap();
        raw.seek(SeekFrom::Start(0)).unwrap();
        raw.write_all(&chunk0).unwrap();
        raw.seek(SeekFrom::Start(4096)).unwrap();
        raw.write_all(&chunk1).unwrap();
        raw.sync_all().unwrap();
    }

    let published = resumed.commit().unwrap();
    assert_eq!(published, dest);
    assert_eq!(fs::read(&dest).unwrap(), full);
    assert!(!partial_path.exists());
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep me");
}

#[test]
fn resumable_open_subtracts_existing_partial_len_from_space_check() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("almost_done.bin");
    let data = vec![0x55u8; 10_000];
    let hash = *blake3::hash(&data).as_bytes();

    // Seed an existing 8_000-byte `.partial` file.
    let tmp_dir = dir.path().join(".arc-tmp");
    fs::create_dir(&tmp_dir).unwrap();
    let hex = blake3::Hash::from(hash).to_hex();
    let partial = tmp_dir.join(format!("{hex}.partial"));
    fs::write(&partial, &data[..8_000]).unwrap();

    // Only 2_000 additional bytes needed; 1_999 fails with required=2_000.
    let err =
        ResumableReceiverFile::open_or_create(&dest, 10_000, hash, |_| Ok(1_999)).unwrap_err();
    assert!(matches!(
        err,
        SafetyError::InsufficientSpace {
            required: 2_000,
            available: 1_999
        }
    ));

    // With 2_000 bytes free (< full 10_000 size), resuming succeeds cleanly.
    let resumed =
        ResumableReceiverFile::open_or_create(&dest, 10_000, hash, |_| Ok(2_000)).unwrap();
    assert_eq!(resumed.temp_path(), partial);
}

#[test]
fn c12_atomic_rename_or_copy_and_c15_fat32_limit() {
    let dir = TempDir::new().unwrap();
    let src = dir.path().join("src.tmp");
    let dst = dir.path().join("published.bin");
    fs::write(&src, b"atomic content").unwrap();

    atomic_rename_or_copy(&src, &dst).unwrap();
    assert!(!src.exists());
    assert_eq!(fs::read(&dst).unwrap(), b"atomic content");

    // C15: FAT32 4 GiB - 1 boundary check.
    validate_fat32_size(true, FAT32_MAX_FILE_SIZE).unwrap();
    let err = validate_fat32_size(true, FAT32_MAX_FILE_SIZE + 1).unwrap_err();
    assert!(matches!(
        err,
        SafetyError::Fat32FileTooLarge {
            size: 4_294_967_296,
            limit: 4_294_967_295
        }
    ));
    validate_fat32_size(false, FAT32_MAX_FILE_SIZE + 1).unwrap();
    check_fat32_limit(dir.path(), 1024).unwrap();
}

#[test]
fn d17_d18_copy_or_reflink_preserves_bytes_and_strips_exec_bits() {
    let dir = TempDir::new().unwrap();
    let src = dir.path().join("existing.sh");
    let dst = dir.path().join("deduped.sh");
    fs::write(&src, b"#!/bin/sh\necho dedup\n").unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).unwrap();
    }

    copy_or_reflink(&src, &dst).unwrap();
    assert_eq!(fs::read(&dst).unwrap(), fs::read(&src).unwrap());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&dst).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & 0o111, 0);
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn resumable_error_paths_abort_and_reopen_truncate() {
    let dir = TempDir::new().unwrap();

    // Disk-full classification (StorageFull + Linux ENOSPC=28)
    assert!(is_disk_full_error(&io::Error::from(
        io::ErrorKind::StorageFull
    )));
    assert!(!is_disk_full_error(&io::Error::from(
        io::ErrorKind::NotFound
    )));
    #[cfg(target_os = "linux")]
    assert!(is_disk_full_error(&io::Error::from_raw_os_error(28)));

    // open_or_create error paths: empty dest & insufficient space
    let hash = *blake3::hash(b"abcd").as_bytes();
    assert!(matches!(
        ResumableReceiverFile::open_or_create(std::path::Path::new(""), 4, hash, |_| Ok(1024)),
        Err(SafetyError::InvalidPath(_))
    ));
    let dest = dir.path().join("aborted.bin");
    assert!(matches!(
        ResumableReceiverFile::open_or_create(&dest, 4096, hash, |_| Ok(512)),
        Err(SafetyError::InsufficientSpace {
            required: 4096,
            available: 512
        })
    ));

    // Create, inspect getters, sync, then abort
    let rf = ResumableReceiverFile::open_or_create(&dest, 4, hash, |_| Ok(4096)).unwrap();
    assert_eq!(rf.final_path(), dest);
    assert_eq!(rf.expected_size(), 4);
    assert_eq!(rf.expected_hash(), &hash);
    assert!(rf.temp_path().exists());

    rf.sync_all().unwrap();
    let temp_p = rf.temp_path().to_path_buf();
    rf.abort().unwrap();
    assert!(!temp_p.exists());

    // Reopen oversized existing partial file truncates and fails commit on hash mismatch
    let partial_dest = dir.path().join("oversized.bin");
    let rf2 = ResumableReceiverFile::open_or_create(&partial_dest, 4, hash, |_| Ok(4096)).unwrap();
    let t2 = rf2.temp_path().to_path_buf();
    drop(rf2);
    fs::write(&t2, b"way-too-long-partial-content").unwrap();
    let rf3 = ResumableReceiverFile::open_or_create(&partial_dest, 4, hash, |_| Ok(4096)).unwrap();
    assert_eq!(fs::metadata(rf3.temp_path()).unwrap().len(), 4);
    assert!(matches!(
        rf3.commit(),
        Err(SafetyError::HashMismatch { .. })
    ));

    // copy_or_reflink error paths
    assert!(matches!(
        copy_or_reflink(&dir.path().join("missing.bin"), &dir.path().join("out.bin")),
        Err(SafetyError::PathNotFound { .. })
    ));
    assert!(matches!(
        copy_or_reflink(dir.path(), &dir.path().join("dir_copy.bin")),
        Err(SafetyError::InvalidPath(_))
    ));
    assert!(atomic_rename_or_copy(&dir.path().join("missing"), &dir.path().join("dst")).is_err());
}

#[test]
fn c09_c15_resumable_open_errors() {
    let dir = TempDir::new().unwrap();
    assert!(matches!(
        ResumableReceiverFile::open_or_create(std::path::Path::new(""), 4, [0; 32], |_| Ok(100)),
        Err(SafetyError::InvalidPath(_))
    ));
    let reg_parent = dir.path().join("not_a_dir");
    fs::write(&reg_parent, b"x").unwrap();
    assert!(matches!(
        ResumableReceiverFile::open_or_create(&reg_parent.join("child"), 4, [0; 32], |_| Ok(100)),
        Err(SafetyError::InvalidPath(_))
    ));

    let bad_tmp_dir = dir.path().join("bad_tmp");
    fs::create_dir(&bad_tmp_dir).unwrap();
    fs::write(bad_tmp_dir.join(".arc-tmp"), b"file-not-dir").unwrap();
    assert!(matches!(
        ResumableReceiverFile::open_or_create(&bad_tmp_dir.join("out.bin"), 4, [0; 32], |_| Ok(
            100
        )),
        Err(SafetyError::InvalidPath(_))
    ));

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_tmp_dir = dir.path().join("sym_tmp");
        fs::create_dir(&sym_tmp_dir).unwrap();
        symlink(dir.path(), sym_tmp_dir.join(".arc-tmp")).unwrap();
        assert!(matches!(
            ResumableReceiverFile::open_or_create(
                &sym_tmp_dir.join("out.bin"),
                4,
                [0; 32],
                |_| Ok(100)
            ),
            Err(SafetyError::SymlinkAtDestination { .. })
        ));
    }
}
