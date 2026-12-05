#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Resumable disk I/O, preallocation, partial corruption recovery, mtime clamping, FAT32 limits,
//! reflink/dedup copy, and bounded async disk write queue tests
//! (Catalog: `C09`–`C12`, `C15`, `C21`, `D04`–`D05`, `D17`–`D18`, `F13`–`F14`, `L04`).

use std::fs::{self, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use arc_safety::{
    DiskWriteQueue, FAT32_MAX_FILE_SIZE, HashPool, ResumableReceiverFile, SafetyError,
    atomic_rename_or_copy, check_fat32_limit, copy_or_reflink, is_disk_full_error,
    preallocate_file, set_safe_mtime, validate_fat32_size,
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
}

#[test]
fn c11_d04_d05_resumable_out_of_order_chunks_corrupt_chunk_and_unrelated_partial() {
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
    let h0 = *blake3::hash(&chunk0).as_bytes();
    let h1 = *blake3::hash(&chunk1).as_bytes();
    let h2 = *blake3::hash(&chunk2).as_bytes();

    // Unrelated partial from another transfer must remain untouched (C11).
    let tmp_dir = dir.path().join(".arc-tmp");
    fs::create_dir(&tmp_dir).unwrap();
    let unrelated = tmp_dir.join("0000000000000000.partial");
    fs::write(&unrelated, b"keep me").unwrap();

    let partial_path = {
        let receiver =
            ResumableReceiverFile::open_or_create(&dest, full_size, full_hash, |_| Ok(1_000_000))
                .unwrap();

        // Write chunk 2 and chunk 1 out of order; leave chunk 0 unwritten.
        receiver.write_verified_chunk(8192, &chunk2, &h2).unwrap();
        receiver.write_verified_chunk(4096, &chunk1, &h1).unwrap();

        // Wrong chunk hash is rejected before touching disk.
        let bad_err = receiver.write_verified_chunk(0, &chunk0, &h1).unwrap_err();
        assert!(matches!(bad_err, SafetyError::HashMismatch { .. }));

        receiver.sync_all().unwrap();
        receiver.temp_path().to_path_buf()
        // Drop without commit() -> partial file preserved for resume.
    };

    assert!(partial_path.exists());
    assert!(!dest.exists());

    // D05: corrupt 1 byte in chunk 1 on disk while paused.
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

    // Resume on same partial file.
    let resumed =
        ResumableReceiverFile::open_or_create(&dest, full_size, full_hash, |_| Ok(1_000_000))
            .unwrap();
    assert_eq!(resumed.expected_size(), full_size);
    assert_eq!(resumed.expected_hash(), &full_hash);
    assert_eq!(resumed.final_path(), dest);

    // D04 + D05: unwritten chunk 0 and corrupted chunk 1 fail verification; intact chunk 2 passes.
    assert!(!resumed.verify_existing_chunk(0, chunk0.len(), &h0).unwrap());
    assert!(
        !resumed
            .verify_existing_chunk(4096, chunk1.len(), &h1)
            .unwrap()
    );
    assert!(
        resumed
            .verify_existing_chunk(8192, chunk2.len(), &h2)
            .unwrap()
    );

    // Refetch missing/corrupt chunks and commit atomically.
    resumed.write_verified_chunk(4096, &chunk1, &h1).unwrap();
    resumed.write_verified_chunk(0, &chunk0, &h0).unwrap();

    let published = resumed.commit().unwrap();
    assert_eq!(published, dest);
    assert_eq!(fs::read(&dest).unwrap(), full);
    assert!(!partial_path.exists());
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep me");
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
fn c21_set_safe_mtime_clamps_future_timestamps() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("timed.txt");
    fs::write(&path, b"time").unwrap();

    let now_unix: i64 = 1_750_000_000;
    let future_unix: i64 = now_unix + 90_000;
    set_safe_mtime(&path, future_unix, now_unix).unwrap();

    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let secs = modified.duration_since(UNIX_EPOCH).unwrap().as_secs();
    assert!(secs <= u64::try_from(now_unix).unwrap());
    assert_eq!(secs, u64::try_from(now_unix).unwrap());

    let past_unix: i64 = now_unix - 3_600;
    set_safe_mtime(&path, past_unix, now_unix).unwrap();
    let modified_past = fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(
        modified_past.duration_since(UNIX_EPOCH).unwrap(),
        Duration::from_secs(u64::try_from(past_unix).unwrap())
    );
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

#[tokio::test]
async fn f13_f14_l04_hash_pool_and_bounded_write_queue_backpressure() {
    let dir = TempDir::new().unwrap();
    let source_a = dir.path().join("source_a.bin");
    let source_b = dir.path().join("source_b.bin");
    let dest_a = dir.path().join("out_a.bin");
    let dest_b = dir.path().join("out_b.bin");

    // Two distinct 256 KiB payloads split into 16 KiB chunks (16 chunks each).
    let payload_a: Vec<u8> = (0..262_144usize)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    let payload_b: Vec<u8> = (0..262_144usize)
        .map(|i| u8::try_from((i + 7) % 241).unwrap())
        .collect();
    fs::write(&source_a, &payload_a).unwrap();
    fs::write(&source_b, &payload_b).unwrap();

    let pool = HashPool::new().unwrap();
    let (hash_a, fp_a) = pool.hash_file_checked(&source_a).unwrap();
    let (hash_b, fp_b) = pool.hash_file_checked(&source_b).unwrap();
    assert_eq!(fp_a.size, u64::try_from(payload_a.len()).unwrap());
    assert_eq!(hash_a, *blake3::hash(&payload_a).as_bytes());
    assert_eq!(hash_b, *blake3::hash(&payload_b).as_bytes());

    let file_a = Arc::new(
        ResumableReceiverFile::open_or_create(&dest_a, fp_a.size, hash_a, |_| Ok(10_000_000))
            .unwrap(),
    );
    let file_b = Arc::new(
        ResumableReceiverFile::open_or_create(&dest_b, fp_b.size, hash_b, |_| Ok(10_000_000))
            .unwrap(),
    );

    // Small bounded capacity (2) forces backpressure across 16+16 concurrent chunk submissions.
    let queue = DiskWriteQueue::new(2).unwrap();
    assert_eq!(queue.capacity(), 2);

    let mut receipts = Vec::new();
    let parts_a: Vec<&[u8]> = payload_a.chunks(16_384).collect();
    let parts_b: Vec<&[u8]> = payload_b.chunks(16_384).collect();
    for idx in (0..parts_a.len()).rev() {
        let offset = u64::try_from(idx * 16_384).unwrap();
        let blk_a = parts_a[idx];
        let blk_b = parts_b[idx];
        receipts.push(
            queue
                .submit_chunk(
                    Arc::clone(&file_a),
                    offset,
                    blk_a.to_vec(),
                    *blake3::hash(blk_a).as_bytes(),
                )
                .await
                .unwrap(),
        );
        receipts.push(
            queue
                .submit_chunk(
                    Arc::clone(&file_b),
                    offset,
                    blk_b.to_vec(),
                    *blake3::hash(blk_b).as_bytes(),
                )
                .await
                .unwrap(),
        );
    }

    for receipt in receipts {
        receipt.wait().await.unwrap();
    }

    queue.shutdown().await.unwrap();

    Arc::try_unwrap(file_a).unwrap().commit().unwrap();
    Arc::try_unwrap(file_b).unwrap().commit().unwrap();

    assert_eq!(fs::read(&dest_a).unwrap(), payload_a);
    assert_eq!(fs::read(&dest_b).unwrap(), payload_b);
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

    // Create, inspect getters, hit chunk bounds & mismatch errors, sync, then abort
    let rf = ResumableReceiverFile::open_or_create(&dest, 4, hash, |_| Ok(4096)).unwrap();
    assert_eq!(rf.final_path(), dest);
    assert_eq!(rf.expected_size(), 4);
    assert_eq!(rf.expected_hash(), &hash);
    assert!(rf.temp_path().exists());

    assert!(matches!(
        rf.write_verified_chunk(2, b"abcd", &hash),
        Err(SafetyError::SizeMismatch { .. })
    ));
    let bad_chunk_hash = [0xFFu8; 32];
    assert!(matches!(
        rf.write_verified_chunk(0, b"abcd", &bad_chunk_hash),
        Err(SafetyError::HashMismatch { .. })
    ));
    assert!(!rf.verify_existing_chunk(10, 4, &hash).unwrap());
    assert!(!rf.verify_existing_chunk(0, 4, &hash).unwrap());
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

    // set_safe_mtime negative timestamp & copy_or_reflink error paths
    let mtime_target = dir.path().join("mtime.txt");
    fs::write(&mtime_target, b"m").unwrap();
    set_safe_mtime(&mtime_target, -100, 1_000_000).unwrap();

    assert!(matches!(
        copy_or_reflink(&dir.path().join("missing.bin"), &dir.path().join("out.bin")),
        Err(SafetyError::PathNotFound { .. })
    ));
    assert!(matches!(
        copy_or_reflink(dir.path(), &dir.path().join("dir_copy.bin")),
        Err(SafetyError::InvalidPath(_))
    ));
    assert!(atomic_rename_or_copy(&dir.path().join("missing"), &dir.path().join("dst")).is_err());

    #[cfg(unix)]
    {
        let link = dir.path().join("sym.txt");
        std::os::unix::fs::symlink(&mtime_target, &link).unwrap();
        assert!(matches!(
            set_safe_mtime(&link, 100, 200),
            Err(SafetyError::SymlinkAtDestination { .. })
        ));
    }
}

#[tokio::test]
async fn c09_c15_resumable_open_errors_and_write_queue_edges() {
    use arc_safety::{DiskWriteQueue, ResumableReceiverFile, SafetyError};
    use std::fs;
    use std::sync::Arc;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let payload = b"direct write queue payload";
    let file_hash = *blake3::hash(payload).as_bytes();
    let chunk_hash = *blake3::hash(payload).as_bytes();

    // `DiskWriteQueue::new(0)` clamps capacity to 1; `write_chunk` direct await works cleanly.
    let q = DiskWriteQueue::new(0).unwrap();
    assert_eq!(q.capacity(), 1);
    let dest = dir.path().join("wq.bin");
    let recv = Arc::new(
        ResumableReceiverFile::open_or_create(
            &dest,
            u64::try_from(payload.len()).unwrap(),
            file_hash,
            |_| Ok(1_000_000),
        )
        .unwrap(),
    );
    q.write_chunk(Arc::clone(&recv), 0, payload.to_vec(), chunk_hash)
        .await
        .unwrap();
    q.shutdown().await.unwrap();
    drop(recv);

    // Dropping queue without explicit shutdown cleanly joins worker thread.
    let implicit_drop_q = DiskWriteQueue::new(2).unwrap();
    drop(implicit_drop_q);

    // Error paths: empty destination, parent is a file, `.arc-tmp` is a file, and symlinks.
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
