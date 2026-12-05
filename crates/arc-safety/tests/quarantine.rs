#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Integration tests for OS download quarantine marking (`C19`).

use std::fs;

use arc_safety::{QuarantineOutcome, apply_quarantine, has_quarantine_marker};
use tempfile::tempdir;

#[test]
fn c19_quarantine_marker_applied_unless_fully_trusted() {
    let dir = tempdir().unwrap();
    let trusted_path = dir.path().join("trusted.txt");
    let untrusted_path = dir.path().join("untrusted.txt");
    fs::write(&trusted_path, b"hello trusted").unwrap();
    fs::write(&untrusted_path, b"hello untrusted").unwrap();

    let skipped = apply_quarantine(&trusted_path, "@alice-7F3A", true).unwrap();
    assert_eq!(skipped, QuarantineOutcome::SkippedTrusted);
    assert!(!has_quarantine_marker(&trusted_path));

    let outcome = apply_quarantine(&untrusted_path, "@bob-1234", false).unwrap();
    assert!(matches!(
        outcome,
        QuarantineOutcome::Applied | QuarantineOutcome::UnsupportedFs
    ));
    if outcome == QuarantineOutcome::Applied {
        assert!(has_quarantine_marker(&untrusted_path));
    }
}
