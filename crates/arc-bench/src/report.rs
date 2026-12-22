//! Metrics, summary statistics and the JSON report.

use super::{Config, CongestionKind, MIB, StackKind, WorkloadFileSpec, WorkloadKind};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    fs::{self},
    path::Path,
};

#[derive(Debug, Clone, Copy, Serialize)]
pub(super) struct RunMetrics {
    pub(super) run_index: usize,
    pub(super) files: usize,
    pub(super) bytes: u64,
    pub(super) import_hash_secs: f64,
    pub(super) transfer_secs: f64,
    pub(super) export_secs: f64,
    pub(super) total_wall_secs: f64,
    pub(super) transfer_mb_s: f64,
    pub(super) transfer_mib_s: f64,
    pub(super) e2e_mb_s: f64,
    pub(super) e2e_mib_s: f64,
    pub(super) import_hash_share_pct: f64,
    pub(super) vm_hwm_kib: Option<u64>,
}

#[derive(Clone, Copy)]
pub(super) struct RunTimings {
    pub(super) run_index: usize,
    pub(super) files: usize,
    pub(super) bytes: u64,
    pub(super) import_hash_secs: f64,
    pub(super) transfer_secs: f64,
    pub(super) export_secs: f64,
    pub(super) total_wall_secs: f64,
    pub(super) vm_hwm_kib: Option<u64>,
}

impl RunMetrics {
    #[allow(clippy::cast_precision_loss)]
    pub(super) fn from_timings(timings: RunTimings) -> Self {
        let mb_dec = (timings.bytes as f64) / 1_000_000.0;
        let mib_bin = (timings.bytes as f64) / (MIB as f64);
        let xfer_denom = timings.transfer_secs.max(f64::MIN_POSITIVE);
        let wall_denom = timings.total_wall_secs.max(f64::MIN_POSITIVE);
        Self {
            run_index: timings.run_index,
            files: timings.files,
            bytes: timings.bytes,
            import_hash_secs: timings.import_hash_secs,
            transfer_secs: timings.transfer_secs,
            export_secs: timings.export_secs,
            total_wall_secs: timings.total_wall_secs,
            transfer_mb_s: mb_dec / xfer_denom,
            transfer_mib_s: mib_bin / xfer_denom,
            e2e_mb_s: mb_dec / wall_denom,
            e2e_mib_s: mib_bin / wall_denom,
            import_hash_share_pct: (timings.import_hash_secs / wall_denom) * 100.0,
            vm_hwm_kib: timings.vm_hwm_kib,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(super) struct SummaryStats {
    pub(super) median: f64,
    pub(super) p95: f64,
    pub(super) min: f64,
    pub(super) max: f64,
}

#[derive(Debug, Serialize)]
pub(super) struct BenchmarkReport {
    pub(super) stack: StackKind,
    pub(super) workload: WorkloadKind,
    pub(super) cc: CongestionKind,
    pub(super) tuned_windows: bool,
    pub(super) runs_requested: usize,
    pub(super) size_mb: u64,
    pub(super) small_count: usize,
    pub(super) total_files_per_run: usize,
    pub(super) total_bytes_per_run: u64,
    pub(super) runs: Vec<RunMetrics>,
    pub(super) transfer_mb_s: SummaryStats,
    pub(super) transfer_mib_s: SummaryStats,
    pub(super) e2e_mb_s: SummaryStats,
    pub(super) e2e_mib_s: SummaryStats,
    pub(super) import_hash_share_pct: SummaryStats,
    pub(super) peak_vm_hwm_mib: Option<f64>,
}

#[allow(clippy::cast_precision_loss)]
pub(super) fn compute_summary(mut values: Vec<f64>) -> SummaryStats {
    if values.is_empty() {
        return SummaryStats {
            median: 0.0,
            p95: 0.0,
            min: 0.0,
            max: 0.0,
        };
    }
    values.sort_by(f64::total_cmp);
    let len = values.len();
    let min = values[0];
    let max = values[len.saturating_sub(1)];
    let mid = len / 2;
    let median = if len % 2 == 1 {
        values[mid]
    } else {
        f64::midpoint(values[mid.saturating_sub(1)], values[mid])
    };
    let p95 = percentile_sorted(&values, 0.95);
    SummaryStats {
        median,
        p95,
        min,
        max,
    }
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub(super) fn percentile_sorted(sorted: &[f64], quantile: f64) -> f64 {
    let Some(first) = sorted.first().copied() else {
        return 0.0;
    };
    let Some(last) = sorted.last().copied() else {
        return 0.0;
    };
    let last_idx = sorted.len().saturating_sub(1);
    if last_idx == 0 {
        return first;
    }
    let pos = (quantile.clamp(0.0, 1.0)) * (last_idx as f64);
    let lo = (pos.floor() as usize).min(last_idx);
    let hi = (pos.ceil() as usize).min(last_idx);
    if lo == hi {
        return sorted.get(lo).copied().unwrap_or(last);
    }
    let frac = pos - (lo as f64);
    let v_lo = sorted.get(lo).copied().unwrap_or(first);
    let v_hi = sorted.get(hi).copied().unwrap_or(last);
    v_lo + frac * (v_hi - v_lo)
}

#[allow(clippy::cast_precision_loss)]
pub(super) fn build_report(
    cfg: &Config,
    specs: &[WorkloadFileSpec],
    total_bytes: u64,
    runs: Vec<RunMetrics>,
) -> BenchmarkReport {
    let peak_vm_hwm_mib = runs
        .iter()
        .filter_map(|r| r.vm_hwm_kib)
        .max()
        .map(|k| (k as f64) / 1024.0);

    BenchmarkReport {
        stack: cfg.stack,
        workload: cfg.workload,
        cc: cfg.cc,
        tuned_windows: cfg.tuned_windows,
        runs_requested: cfg.runs,
        size_mb: cfg.size_mb,
        small_count: cfg.small_count,
        total_files_per_run: specs.len(),
        total_bytes_per_run: total_bytes,
        transfer_mb_s: compute_summary(runs.iter().map(|r| r.transfer_mb_s).collect()),
        transfer_mib_s: compute_summary(runs.iter().map(|r| r.transfer_mib_s).collect()),
        e2e_mb_s: compute_summary(runs.iter().map(|r| r.e2e_mb_s).collect()),
        e2e_mib_s: compute_summary(runs.iter().map(|r| r.e2e_mib_s).collect()),
        import_hash_share_pct: compute_summary(
            runs.iter().map(|r| r.import_hash_share_pct).collect(),
        ),
        runs,
        peak_vm_hwm_mib,
    }
}

pub(super) fn write_json_report(path: &Path, report: &BenchmarkReport) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("create json parent dir {}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(report).context("serialize JSON report")?;
    fs::write(path, format!("{json}\n"))
        .with_context(|| format!("write JSON report {}", path.display()))?;
    Ok(())
}
