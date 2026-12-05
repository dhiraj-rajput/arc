//! Compact verified-chunk bitfield for resumable transfers (`D04`, `D19`).

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::error::StorageError;

/// Compact bitset tracking verified chunks for a single file transfer.
///
/// Only chunks explicitly passed to [`RangeBitfield::mark_verified`] are marked as verified
/// (`D04`), and progress is monotonically non-decreasing and strictly clamped to `0.0..=100.0`
/// (`D19`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeBitfield {
    chunk_count: u64,
    bytes: Vec<u8>,
}

impl RangeBitfield {
    /// Creates an empty bitfield for `chunk_count` chunks with all bits cleared.
    #[must_use]
    pub fn new(chunk_count: u64) -> Self {
        let byte_len = usize::try_from(chunk_count.div_ceil(8)).unwrap_or(0);
        Self {
            chunk_count,
            bytes: vec![0u8; byte_len],
        }
    }

    /// Creates an empty bitfield, returning an error if `chunk_count` exceeds addressable memory.
    pub fn try_new(chunk_count: u64) -> Result<Self, StorageError> {
        let byte_len = expected_byte_len(chunk_count)?;
        Ok(Self {
            chunk_count,
            bytes: vec![0u8; byte_len],
        })
    }

    /// Reconstructs a bitfield from serialized bytes, validating length and zeroed padding bits.
    pub fn from_bytes(chunk_count: u64, bytes: &[u8]) -> Result<Self, StorageError> {
        let expected_len = expected_byte_len(chunk_count)?;
        if bytes.len() != expected_len {
            return Err(StorageError::Serialization(format!(
                "bitfield byte length {} does not match expected {} for {} chunks",
                bytes.len(),
                expected_len,
                chunk_count
            )));
        }

        let rem = chunk_count % 8;
        if rem != 0
            && let Some(&last) = bytes.last()
        {
            // Reject non-zero bits beyond `chunk_count` so deserialization never invents chunks.
            let valid_mask = (1u8 << rem).wrapping_sub(1);
            if (last & !valid_mask) != 0 {
                return Err(StorageError::Serialization(
                    "bitfield contains non-zero padding bits beyond chunk_count".to_owned(),
                ));
            }
        }

        Ok(Self {
            chunk_count,
            bytes: bytes.to_vec(),
        })
    }

    /// Returns the total number of chunks covered by this bitfield.
    #[must_use]
    pub const fn chunk_count(&self) -> u64 {
        self.chunk_count
    }

    /// Serializes the bitfield to its compact byte representation.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.bytes.clone()
    }

    /// Marks chunk `idx` as verified (`D04`).
    pub fn mark_verified(&mut self, idx: u64) -> Result<(), StorageError> {
        if idx >= self.chunk_count {
            return Err(StorageError::ChunkOutOfBounds {
                index: idx,
                chunk_count: self.chunk_count,
            });
        }
        let byte_idx = usize::try_from(idx / 8).map_err(|_| StorageError::ChunkOutOfBounds {
            index: idx,
            chunk_count: self.chunk_count,
        })?;
        let bit_idx = idx % 8;
        if let Some(slot) = self.bytes.get_mut(byte_idx) {
            *slot |= 1u8 << bit_idx;
            Ok(())
        } else {
            Err(StorageError::ChunkOutOfBounds {
                index: idx,
                chunk_count: self.chunk_count,
            })
        }
    }

    /// Returns `true` if chunk `idx` is verified; out-of-bounds indices return `false`.
    #[must_use]
    pub fn is_verified(&self, idx: u64) -> bool {
        if idx >= self.chunk_count {
            return false;
        }
        let Ok(byte_idx) = usize::try_from(idx / 8) else {
            return false;
        };
        let bit_idx = idx % 8;
        self.bytes
            .get(byte_idx)
            .is_some_and(|b| (b & (1u8 << bit_idx)) != 0)
    }

    /// Returns the total count of verified chunks.
    #[must_use]
    pub fn verified_count(&self) -> u64 {
        self.bytes
            .iter()
            .fold(0u64, |acc, &b| {
                acc.saturating_add(u64::from(b.count_ones()))
            })
            .min(self.chunk_count)
    }

    /// Returns contiguous `[start, end)` ranges of unverified chunk indices.
    #[must_use]
    pub fn missing_ranges(&self) -> Vec<Range<u64>> {
        let mut ranges = Vec::new();
        let mut current_start: Option<u64> = None;

        for (byte_pos, &byte) in self.bytes.iter().enumerate() {
            let base = u64::try_from(byte_pos)
                .unwrap_or(u64::MAX)
                .saturating_mul(8);
            if base >= self.chunk_count {
                break;
            }
            let valid_bits = self.chunk_count.saturating_sub(base).min(8);

            if byte == 0xFF {
                if let Some(start) = current_start.take() {
                    ranges.push(start..base);
                }
                continue;
            }
            if byte == 0x00 {
                if current_start.is_none() {
                    current_start = Some(base);
                }
                continue;
            }

            for bit in 0..valid_bits {
                let idx = base.saturating_add(bit);
                let is_set = (byte & (1u8 << bit)) != 0;
                match (is_set, current_start) {
                    (false, None) => current_start = Some(idx),
                    (true, Some(start)) => {
                        ranges.push(start..idx);
                        current_start = None;
                    }
                    _ => {}
                }
            }
        }

        if let Some(start) = current_start {
            ranges.push(start..self.chunk_count);
        }

        ranges
    }

    /// Returns `true` when all chunks in `0..chunk_count` are verified.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.verified_count() == self.chunk_count
    }

    /// Returns completion percentage strictly clamped to `0.0..=100.0` (`D19`).
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn progress_pct(&self) -> f64 {
        if self.chunk_count == 0 {
            return 100.0;
        }
        let verified = self.verified_count();
        let pct = (verified as f64 / self.chunk_count as f64) * 100.0;
        pct.clamp(0.0, 100.0)
    }
}

fn expected_byte_len(chunk_count: u64) -> Result<usize, StorageError> {
    usize::try_from(chunk_count.div_ceil(8)).map_err(|_| {
        StorageError::Serialization(format!(
            "chunk_count {chunk_count} exceeds addressable bitfield size"
        ))
    })
}
