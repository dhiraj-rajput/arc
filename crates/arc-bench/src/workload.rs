//! Generating the files a run transfers.

use super::{
    Config, FSYNC_THRESHOLD_BYTES, MIB, MIXED_LARGE_BYTES, MIXED_MEDIUM_BYTES, MIXED_MEDIUM_COUNT,
    MIXED_SMALL_COUNT, SMALL_FILE_BYTES, WorkloadKind,
};
use anyhow::{Context, Result, anyhow};
use arc_safety::sanitize_rel_path;
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::Path,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkloadFileSpec {
    pub(super) rel_path: String,
    pub(super) size_bytes: u64,
}

pub(super) fn build_workload_specs(cfg: &Config) -> Result<Vec<WorkloadFileSpec>> {
    match cfg.workload {
        WorkloadKind::Large => {
            let size_bytes = cfg
                .size_mb
                .checked_mul(MIB)
                .ok_or_else(|| anyhow!("size_mb * 1 MiB overflows u64"))?;
            Ok(vec![WorkloadFileSpec {
                rel_path: "payload.bin".to_owned(),
                size_bytes,
            }])
        }
        WorkloadKind::Small => {
            let mut specs = Vec::with_capacity(cfg.small_count);
            for idx in 0..cfg.small_count {
                specs.push(WorkloadFileSpec {
                    rel_path: format!("small/file_{idx:05}.bin"),
                    size_bytes: SMALL_FILE_BYTES,
                });
            }
            Ok(specs)
        }
        WorkloadKind::Mixed => {
            let capacity = 1usize
                .saturating_add(MIXED_MEDIUM_COUNT)
                .saturating_add(MIXED_SMALL_COUNT);
            let mut specs = Vec::with_capacity(capacity);
            specs.push(WorkloadFileSpec {
                rel_path: "large/archive-00.bin".to_owned(),
                size_bytes: MIXED_LARGE_BYTES,
            });
            for idx in 0..MIXED_MEDIUM_COUNT {
                specs.push(WorkloadFileSpec {
                    rel_path: format!("medium/pack-{idx:02}.bin"),
                    size_bytes: MIXED_MEDIUM_BYTES,
                });
            }
            for idx in 0..MIXED_SMALL_COUNT {
                specs.push(WorkloadFileSpec {
                    rel_path: format!("small/chunk-{idx:03}.bin"),
                    size_bytes: SMALL_FILE_BYTES,
                });
            }
            Ok(specs)
        }
    }
}

pub(super) fn total_spec_bytes(specs: &[WorkloadFileSpec]) -> Result<u64> {
    let mut total: u64 = 0;
    for spec in specs {
        total = total
            .checked_add(spec.size_bytes)
            .ok_or_else(|| anyhow!("total workload bytes overflows u64"))?;
    }
    Ok(total)
}

/// Fills `buf` with non-compressible pseudo-random bytes using `SplitMix64` and writes `total_bytes`.
pub(super) fn write_random_file(
    path: &Path,
    total_bytes: u64,
    seed: u64,
    scratch: &mut [u8],
) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create dir {}", parent.display()))?;
    }
    let file = File::create(path).with_context(|| format!("create {}", path.display()))?;
    let buf_cap = usize::try_from(total_bytes.min(MIB))
        .unwrap_or(1024 * 1024)
        .max(4096);
    let mut writer = BufWriter::with_capacity(buf_cap, file);
    let mut state = seed ^ 0x9E37_79B9_7F4A_7C15;
    let mut remaining = total_bytes;
    let scratch_len_u64 = u64::try_from(scratch.len()).unwrap_or(u64::MAX);

    while remaining > 0 {
        let chunk_len_u64 = remaining.min(scratch_len_u64);
        let chunk_len = usize::try_from(chunk_len_u64).context("chunk_len overflow")?;
        for word in scratch[..chunk_len].as_chunks_mut::<8>().0 {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            word.copy_from_slice(&z.to_le_bytes());
        }
        let rem_tail = chunk_len % 8;
        if rem_tail > 0 {
            let tail_start = chunk_len.saturating_sub(rem_tail);
            state = state.wrapping_add(1);
            scratch[tail_start..chunk_len].copy_from_slice(&state.to_le_bytes()[..rem_tail]);
        }
        writer.write_all(&scratch[..chunk_len])?;
        remaining = remaining.saturating_sub(chunk_len_u64);
    }

    writer.flush()?;
    if total_bytes >= FSYNC_THRESHOLD_BYTES {
        writer.get_ref().sync_all()?;
    }
    Ok(())
}

pub(super) fn generate_workload_files(
    src_dir: &Path,
    specs: &[WorkloadFileSpec],
    run_seed: u64,
) -> Result<()> {
    let max_file_bytes = specs.iter().map(|s| s.size_bytes).max().unwrap_or(0);
    let scratch_len = usize::try_from(max_file_bytes.min(MIB))
        .unwrap_or(1024 * 1024)
        .max(4096);
    let mut scratch = vec![0_u8; scratch_len];

    for (idx, spec) in specs.iter().enumerate() {
        let safe_rel = sanitize_rel_path(&spec.rel_path)
            .map_err(|err| anyhow!("invalid workload path '{}': {err}", spec.rel_path))?;
        let file_path = src_dir.join(safe_rel);
        let idx_u64 = u64::try_from(idx).unwrap_or(0);
        let file_seed = run_seed
            .wrapping_mul(0xD6E8_FEB8_6659_FD93)
            .wrapping_add(idx_u64)
            .wrapping_add(1);
        write_random_file(&file_path, spec.size_bytes, file_seed, &mut scratch)?;
    }

    Ok(())
}
