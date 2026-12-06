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
    let err = AtomicReceiverFile::create(&dest, 3, hash, |_| Ok(1_000_000)).unwrap_err();
    assert!(matches!(err, SafetyError::DestinationReadOnly { .. }));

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
