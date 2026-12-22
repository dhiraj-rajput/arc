#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use arc_safety::{
    MAX_COMPONENT_BYTES, MAX_PATH_BYTES, SafetyError, sanitize_rel_path, scan_sender_path,
};
use tempfile::TempDir;

#[test]
fn b16_special_punctuation_and_emoji_round_trip() {
    let dir = TempDir::new().unwrap();
    #[cfg(windows)]
    let tricky_name = "hello 'world' (q); $var 🚀.txt";
    #[cfg(not(windows))]
    let tricky_name = "hello 'world' \"q\"; $var 🚀.txt";
    fs::write(dir.path().join(tricky_name), b"data").unwrap();

    let scanned = scan_sender_path(dir.path()).unwrap();
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].rel_path, PathBuf::from(tricky_name));

    let rel = sanitize_rel_path(&format!("folder/{tricky_name}")).unwrap();
    assert_eq!(rel, PathBuf::from("folder").join(tricky_name));
}

#[test]
fn b18_nfc_and_nfd_paths_normalize_identically() {
    let nfd = "dir/caf\u{0065}\u{0301}.txt";
    let nfc = "dir/caf\u{00e9}.txt";

    let decomposed = sanitize_rel_path(nfd).unwrap();
    let composed = sanitize_rel_path(nfc).unwrap();
    assert_eq!(decomposed, composed);
}

#[test]
fn b19_255_byte_component_allowed_and_over_4096_path_rejected() {
    let dir = TempDir::new().unwrap();
    let max_name = "a".repeat(MAX_COMPONENT_BYTES);
    assert_eq!(
        sanitize_rel_path(&max_name).unwrap(),
        PathBuf::from(&max_name)
    );
    #[cfg(not(windows))]
    {
        fs::write(dir.path().join(&max_name), b"ok").unwrap();
        let scanned = scan_sender_path(dir.path()).unwrap();
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].rel_path, PathBuf::from(&max_name));
    }
    #[cfg(windows)]
    {
        let win_safe = "a".repeat(120);
        fs::write(dir.path().join(&win_safe), b"ok").unwrap();
        let scanned = scan_sender_path(dir.path()).unwrap();
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].rel_path, PathBuf::from(&win_safe));
    }

    // Construct a path exceeding MAX_PATH_BYTES (4096)
    let mut long_path = dir.path().to_path_buf();
    let seg = "d".repeat(200);
    while long_path.as_os_str().len() <= MAX_PATH_BYTES {
        long_path.push(&seg);
    }
    let err = scan_sender_path(&long_path).unwrap_err();
    assert!(matches!(err, SafetyError::PathTooLong { .. }));
}
