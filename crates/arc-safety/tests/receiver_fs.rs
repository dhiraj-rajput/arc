#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use arc_safety::{
    AtomicReceiverFile, SafetyError, resolve_collision, sanitize_component, sanitize_rel_path,
};
use tempfile::TempDir;

#[test]
fn c01_path_traversal_and_rooted_paths_rejected() {
    let bad_inputs = [
        "",
        "a\0b",
        "../x",
        "a/../b",
        "./a",
        "a/./b",
        "a//b",
        "/etc/passwd",
        "\\windows\\system32",
        "\\\\server\\share\\file",
        "//server/share/file",
        "C:",
        "C:\\secret",
        "c:/secret",
        "a\\..\\b",
    ];

    for raw in bad_inputs {
        let res = sanitize_rel_path(raw);
        assert!(res.is_err(), "expected rejection for {raw:?}, got {res:?}");
    }

    assert_eq!(
        sanitize_rel_path("photos/2026/img.png").unwrap(),
        PathBuf::from("photos").join("2026").join("img.png")
    );
}

#[test]
fn c02_windows_reserved_names_and_trailing_dots_spaces_renamed() {
    let reserved = [
        "CON",
        "con",
        "PRN",
        "AUX",
        "NUL",
        "NUL.txt",
        "com1",
        "COM9.tar.gz",
        "LPT1",
        "lpt9.log",
    ];
    for name in reserved {
        let sanitized = sanitize_component(name);
        assert!(
            sanitized.starts_with('_'),
            "expected prefix rename for {name}, got {sanitized}"
        );
        assert_ne!(sanitized.to_ascii_uppercase(), name.to_ascii_uppercase());
    }

    assert_eq!(sanitize_component("report."), "report_2E");
    assert_eq!(sanitize_component("report "), "report_20");
    assert_eq!(sanitize_component("report. "), "report_2E_20");
    assert_eq!(sanitize_component("."), "_2E");
    assert_eq!(sanitize_component(".."), "_2E_2E");
    assert_eq!(sanitize_component(""), "_");
}

#[test]
fn c03_windows_illegal_chars_mapped_to_hex_escapes() {
    let sanitized = sanitize_component("a:b?c*d|e<f>g\"h");
    assert_eq!(sanitized, "a_3Ab_3Fc_2Ad_7Ce_3Cf_3Eg_22h");
}

#[test]
fn c04_c06_resolve_collision_keep_both() {
    let existing: HashSet<PathBuf> = [
        PathBuf::from("dir/photo.jpg"),
        PathBuf::from("dir/photo (1).jpg"),
        PathBuf::from("README"),
    ]
    .into_iter()
    .collect();

    let next_photo = resolve_collision(|p| existing.contains(p), Path::new("dir/photo.jpg"));
    assert_eq!(next_photo, PathBuf::from("dir/photo (2).jpg"));

    let next_readme = resolve_collision(|p| existing.contains(p), Path::new("README"));
    assert_eq!(next_readme, PathBuf::from("README (1)"));

    let fresh = resolve_collision(|p| existing.contains(p), Path::new("dir/new.jpg"));
    assert_eq!(fresh, PathBuf::from("dir/new.jpg"));
}

#[test]
fn c07_readonly_destination_rejected_before_download() {
    let dir = TempDir::new().unwrap();
    let ro_dir = dir.path().join("readonly");
    fs::create_dir(&ro_dir).unwrap();

    let mut perms = fs::metadata(&ro_dir).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&ro_dir, perms).unwrap();

    let dest = ro_dir.join("file.bin");
    let hash = *blake3::hash(b"abc").as_bytes();
    #[cfg(unix)]
    {
        let err = AtomicReceiverFile::create(&dest, 3, hash, |_| Ok(1_000_000)).unwrap_err();
        assert!(matches!(err, SafetyError::DestinationReadOnly { .. }));
    }
    #[cfg(not(unix))]
    {
        // On Windows, folder FILE_ATTRIBUTE_READONLY is a shell display hint and still allows writes.
        let recv = AtomicReceiverFile::create(&dest, 3, hash, |_| Ok(1_000_000)).unwrap();
        drop(recv);
    }

    // Restore write permission so TempDir cleanup succeeds cleanly.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    #[allow(clippy::permissions_set_readonly_false)] // Unix is handled above.
    {
        let mut restore = fs::metadata(&ro_dir).unwrap().permissions();
        restore.set_readonly(false);
        fs::set_permissions(&ro_dir, restore).unwrap();
    }
}

#[test]
fn c08_insufficient_space_rejected_with_exact_numbers() {
    let dir = TempDir::new().unwrap();
    let dest = dir.path().join("big.bin");
    let hash = [0u8; 32];

    let err = AtomicReceiverFile::create(&dest, 10_000, hash, |_| Ok(4_096)).unwrap_err();
    assert!(matches!(
        err,
        SafetyError::InsufficientSpace {
            required: 10_000,
            available: 4_096
        }
    ));
}

#[test]
fn atomic_receiver_file_verifies_blake3_and_publishes_atomically() {
    let dir = TempDir::new().unwrap();
    let data = b"hello verified world";
    let hash = *blake3::hash(data).as_bytes();
    let dest = dir.path().join("hello.txt");

    let mut receiver =
        AtomicReceiverFile::create(&dest, u64::try_from(data.len()).unwrap(), hash, |_| {
            Ok(1_000_000)
        })
        .unwrap();
    assert!(receiver.temp_path().exists());
    assert!(!dest.exists());

    receiver.write_chunk(&data[..6]).unwrap();
    receiver.write_chunk(&data[6..]).unwrap();
    let published = receiver.commit().unwrap();

    assert_eq!(published, dest);
    assert_eq!(fs::read(&dest).unwrap(), data);

    // Hash mismatch rejects and removes partial file
    let bad_dest = dir.path().join("bad.txt");
    let mut bad =
        AtomicReceiverFile::create(&bad_dest, u64::try_from(data.len()).unwrap(), hash, |_| {
            Ok(1_000_000)
        })
        .unwrap();
    let bad_temp = bad.temp_path().to_path_buf();
    bad.write_chunk(b"hello corruptd world").unwrap();
    let err = bad.commit().unwrap_err();
    assert!(matches!(err, SafetyError::HashMismatch { .. }));
    assert!(!bad_dest.exists());
    assert!(!bad_temp.exists());

    // Size mismatch rejects and removes partial file
    let size_dest = dir.path().join("size_bad.txt");
    let mut size_bad =
        AtomicReceiverFile::create(&size_dest, u64::try_from(data.len()).unwrap(), hash, |_| {
            Ok(1_000_000)
        })
        .unwrap();
    let size_temp = size_bad.temp_path().to_path_buf();
    size_bad.write_chunk(b"short").unwrap();
    assert_eq!(size_bad.bytes_written(), 5);
    assert_eq!(size_bad.final_path(), size_dest);
    let err = size_bad.commit().unwrap_err();
    assert!(matches!(err, SafetyError::SizeMismatch { .. }));
    assert!(!size_temp.exists());

    // std::io::Write trait + Drop cleanup on uncommitted partial file
    let io_dest = dir.path().join("io_write.txt");
    let mut io_recv =
        AtomicReceiverFile::create(&io_dest, u64::try_from(data.len()).unwrap(), hash, |_| {
            Ok(1_000_000)
        })
        .unwrap();
    std::io::Write::write_all(&mut io_recv, data).unwrap();
    std::io::Write::flush(&mut io_recv).unwrap();
    assert_eq!(io_recv.commit().unwrap(), io_dest);

    let drop_dest = dir.path().join("dropped.txt");
    let drop_temp = {
        let mut d = AtomicReceiverFile::create(&drop_dest, 4, hash, |_| Ok(1_000_000)).unwrap();
        d.write_chunk(b"ab").unwrap();
        let t = d.temp_path().to_path_buf();
        assert!(t.exists());
        t
    };
    assert!(!drop_temp.exists());
}

#[test]
fn sanitize_component_never_exceeds_255_bytes_after_escaping_and_prefix() {
    let inputs = [
        format!("{}{}", "a".repeat(240), "....."),
        format!("{}{}", "a".repeat(239), "     "),
        format!("CON.{}", "a".repeat(250)),
        format!("NUL.{}", "x".repeat(238)),
        format!("{}x", ".".repeat(300)),
        format!("{}...{}", "a".repeat(238), "b".repeat(20)),
        ":".repeat(200),
    ];

    for raw in inputs {
        let sanitized = sanitize_component(&raw);
        assert!(
            sanitized.len() <= 255,
            "sanitized len {} > 255 for input len {}",
            sanitized.len(),
            raw.len()
        );
        assert_ne!(sanitized, "");
        assert!(
            !sanitized.ends_with('.') && !sanitized.ends_with(' '),
            "trailing dot/space survived in {sanitized:?}"
        );
    }
}

#[test]
fn concurrent_atomic_receiver_files_same_hash_use_distinct_temp_paths() {
    let dir = TempDir::new().unwrap();
    let data = b"identical content";
    let hash = *blake3::hash(data).as_bytes();
    let len = u64::try_from(data.len()).unwrap();

    let mut r1 =
        AtomicReceiverFile::create(&dir.path().join("a.bin"), len, hash, |_| Ok(1_000_000))
            .unwrap();
    let mut r2 =
        AtomicReceiverFile::create(&dir.path().join("b.bin"), len, hash, |_| Ok(1_000_000))
            .unwrap();
    assert_ne!(r1.temp_path(), r2.temp_path());

    r1.write_chunk(data).unwrap();
    r2.write_chunk(data).unwrap();
    assert_eq!(r1.commit().unwrap(), dir.path().join("a.bin"));
    assert_eq!(r2.commit().unwrap(), dir.path().join("b.bin"));
}

#[cfg(unix)]
#[test]
fn commit_keep_both_handles_dangling_symlinks_without_loop_or_overwrite() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new().unwrap();
    let data = b"keep-both payload";
    let hash = *blake3::hash(data).as_bytes();
    let len = u64::try_from(data.len()).unwrap();

    // Case 1: existing regular file + dangling symlink at "(1)" must skip "(1)" and publish "(2)".
    let wanted = dir.path().join("photo.jpg");
    fs::write(&wanted, b"existing").unwrap();
    let dangling_one = dir.path().join("photo (1).jpg");
    symlink(dir.path().join("nonexistent-target"), &dangling_one).unwrap();

    let mut recv = AtomicReceiverFile::create(&wanted, len, hash, |_| Ok(1_000_000)).unwrap();
    recv.write_chunk(data).unwrap();
    let published = recv.commit_keep_both(&wanted).unwrap();
    assert_eq!(published, dir.path().join("photo (2).jpg"));
    assert_eq!(fs::read(&published).unwrap(), data);
    assert!(
        fs::symlink_metadata(&dangling_one)
            .unwrap()
            .file_type()
            .is_symlink()
    );

    // Case 2: dangling symlink planted directly at destination after create() -> SymlinkAtDestination.
    let race = dir.path().join("race.jpg");
    let mut recv2 = AtomicReceiverFile::create(&race, len, hash, |_| Ok(1_000_000)).unwrap();
    recv2.write_chunk(data).unwrap();
    symlink(dir.path().join("nowhere"), &race).unwrap();
    let err = recv2.commit_keep_both(&race).unwrap_err();
    assert!(matches!(err, SafetyError::SymlinkAtDestination { .. }));
}

#[test]
fn atomic_receiver_getters_write_trait_and_mismatch_errors() {
    use std::io::Write as _;

    let dir = TempDir::new().unwrap();
    let data = b"hello atomic";
    let hash = *blake3::hash(data).as_bytes();
    let len = u64::try_from(data.len()).unwrap();

    // Size mismatch on commit_keep_both
    let dst_short = dir.path().join("short.bin");
    let mut short_f = AtomicReceiverFile::create(&dst_short, len, hash, |_| Ok(1_000_000)).unwrap();
    assert_eq!(short_f.final_path(), dst_short);
    assert_eq!(short_f.bytes_written(), 0);
    short_f.write_all(b"hi").unwrap();
    short_f.flush().unwrap();
    assert_eq!(short_f.bytes_written(), 2);
    assert!(matches!(
        short_f.commit_keep_both(&dst_short),
        Err(SafetyError::SizeMismatch {
            expected: 12,
            actual: 2
        })
    ));

    // Hash mismatch on commit
    let dst_bad = dir.path().join("badhash.bin");
    let mut bad_f = AtomicReceiverFile::create(&dst_bad, len, hash, |_| Ok(1_000_000)).unwrap();
    bad_f.write_all(b"HELLO ATOMIC").unwrap();
    assert!(matches!(
        bad_f.commit(),
        Err(SafetyError::HashMismatch { .. })
    ));
}
