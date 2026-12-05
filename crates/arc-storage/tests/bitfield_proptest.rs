#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Property-based and unit tests for [`RangeBitfield`].
//!
//! `docs/ARC-PLAN.md` §10.3 catalog coverage:
//! - `D04`: Resume state never claims unwritten/unverified chunks as verified.
//! - `D19`: Progress never exceeds `100.0%`, never goes below `0.0%`, and is monotonically non-decreasing.

use arc_storage::{RangeBitfield, StorageError};
use proptest::prelude::*;

proptest! {
    /// `D04` & `D19`: Arbitrary `mark_verified` sequences keep progress monotonic in `0.0..=100.0`,
    /// never mark unrequested indices, and round-trip losslessly via `to_bytes`/`from_bytes`.
    #[test]
    fn d04_d19_bitfield_mark_sequence_and_roundtrip(
        chunk_count in 1u64..=512,
        marks in proptest::collection::vec(0u64..512, 0..300),
    ) {
        let mut bf = RangeBitfield::new(chunk_count);
        let mut prev_pct = bf.progress_pct();
        assert!((0.0..=100.0).contains(&prev_pct));
        assert_eq!(bf.verified_count(), 0);
        assert!(!bf.is_complete());

        let mut expected = vec![false; usize::try_from(chunk_count).unwrap()];
        for raw_idx in marks {
            let idx = raw_idx.checked_rem(chunk_count).unwrap();
            bf.mark_verified(idx).unwrap();
            expected[usize::try_from(idx).unwrap()] = true;

            let pct = bf.progress_pct();
            assert!((0.0..=100.0).contains(&pct), "progress out of bounds: {pct}");
            assert!(
                pct >= prev_pct,
                "D19 violated: progress decreased from {prev_pct} to {pct}"
            );
            prev_pct = pct;
        }

        // Verify D04: exact match between requested marks and bitfield state.
        let mut expected_verified = 0u64;
        for (i, &was_marked) in expected.iter().enumerate() {
            let idx = u64::try_from(i).unwrap();
            assert_eq!(bf.is_verified(idx), was_marked);
            if was_marked {
                expected_verified = expected_verified.saturating_add(1);
            }
        }
        assert_eq!(bf.verified_count(), expected_verified);
        assert_eq!(bf.is_complete(), expected_verified == chunk_count);

        // Missing ranges cover exactly the unverified indices with no gaps or overlaps.
        let missing = bf.missing_ranges();
        let mut reconstructed = vec![true; expected.len()];
        let mut prev_end = 0u64;
        for r in &missing {
            assert!(r.start < r.end);
            assert!(r.start >= prev_end);
            assert!(r.end <= chunk_count);
            prev_end = r.end;
            for idx in r.clone() {
                reconstructed[usize::try_from(idx).unwrap()] = false;
            }
        }
        assert_eq!(reconstructed, expected);

        // Round-trip serialization preserves exact bitfield state.
        let encoded = bf.to_bytes();
        let decoded = RangeBitfield::from_bytes(chunk_count, &encoded).unwrap();
        assert_eq!(decoded, bf);
        assert_eq!(decoded.verified_count(), expected_verified);
        assert_eq!(decoded.missing_ranges(), missing);
    }
}

/// `D04`: Out-of-bounds indices are rejected and never mutate bitfield state.
#[test]
fn d04_out_of_bounds_and_padding_bits_rejected() {
    let mut bf = RangeBitfield::new(10);
    let err = bf.mark_verified(10).unwrap_err();
    assert!(matches!(
        err,
        StorageError::ChunkOutOfBounds {
            index: 10,
            chunk_count: 10
        }
    ));
    assert!(!bf.is_verified(10));
    assert_eq!(bf.verified_count(), 0);

    // Non-zero padding bit beyond chunk_count=10 (bit 2 of byte 1 -> 0b0000_0100) must fail.
    let err = RangeBitfield::from_bytes(10, &[0x00, 0x04]).unwrap_err();
    assert!(matches!(err, StorageError::Serialization(_)));

    // Wrong byte length must fail.
    let err = RangeBitfield::from_bytes(10, &[0x00]).unwrap_err();
    assert!(matches!(err, StorageError::Serialization(_)));
}

/// `D19`: Zero-chunk transfers and full transfers report exact 100.0% without NaN or overshoot.
#[test]
fn d19_zero_and_complete_progress_bounds() {
    let empty = RangeBitfield::new(0);
    assert!(empty.is_complete());
    assert_eq!(empty.verified_count(), 0);
    assert_eq!(empty.missing_ranges(), Vec::new());
    assert!((empty.progress_pct() - 100.0).abs() < f64::EPSILON);

    let mut bf = RangeBitfield::new(13);
    assert!((bf.progress_pct() - 0.0).abs() < f64::EPSILON);
    assert_eq!(bf.missing_ranges(), vec![0..13]);

    for idx in 0..13 {
        bf.mark_verified(idx).unwrap();
    }
    assert!(bf.is_complete());
    assert_eq!(bf.missing_ranges(), Vec::new());
    assert!((bf.progress_pct() - 100.0).abs() < f64::EPSILON);
}
