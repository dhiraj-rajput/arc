//! Phase 2 Gate G1 benchmark harness (`arc-bench`).
//!
//! Benchmarks `iroh` 1.6 + `iroh-blobs` 0.105 disk-to-disk loopback transfers across
//! `large` (single file), `small` (`N x 4 KiB` collection), and `mixed` (tree collection)
//! workloads, measuring import/hash share, transfer throughput, E2E throughput, and peak `VmHWM`.

mod config;
mod export;
mod report;
mod runner;
mod stage;
mod transport;
mod workload;

use anyhow::Result;

use config::{
    Config, CongestionKind, KIB, MIB, MIXED_LARGE_BYTES, MIXED_MEDIUM_BYTES, MIXED_MEDIUM_COUNT,
    MIXED_SMALL_COUNT, SEND_WND_64_MIB, SMALL_FILE_BYTES, STREAM_RWND_32_MIB, WorkloadKind,
    parse_args_from,
};
use report::{BenchmarkReport, RunMetrics, RunTimings, build_report, write_json_report};
use runner::execute_benchmark;
use workload::{WorkloadFileSpec, build_workload_specs, generate_workload_files, total_spec_bytes};

#[tokio::main]
async fn main() -> Result<()> {
    // nosemgrep: rust.lang.security.args.args
    let Some(cfg) = parse_args_from(std::env::args().skip(1))? else {
        return Ok(());
    };
    let report = execute_benchmark(&cfg).await?;
    if let Some(json_path) = &cfg.json_out {
        write_json_report(json_path, &report)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::compute_summary;
    use crate::runner::run_once;

    #[test]
    fn workload_specs_match_expected_counts_and_bytes() -> Result<()> {
        let large_cfg = Config {
            workload: WorkloadKind::Large,
            size_mb: 16,
            ..Config::default()
        };
        let large_specs = build_workload_specs(&large_cfg)?;
        assert_eq!(large_specs.len(), 1);
        assert_eq!(total_spec_bytes(&large_specs)?, 16 * MIB);

        let small_cfg = Config {
            workload: WorkloadKind::Small,
            small_count: 50,
            ..Config::default()
        };
        let small_specs = build_workload_specs(&small_cfg)?;
        assert_eq!(small_specs.len(), 50);
        assert_eq!(total_spec_bytes(&small_specs)?, 50 * SMALL_FILE_BYTES);

        let mixed_cfg = Config {
            workload: WorkloadKind::Mixed,
            ..Config::default()
        };
        let mixed_specs = build_workload_specs(&mixed_cfg)?;
        assert_eq!(mixed_specs.len(), 211);
        assert_eq!(
            total_spec_bytes(&mixed_specs)?,
            MIXED_LARGE_BYTES + 10 * MIXED_MEDIUM_BYTES + 200 * SMALL_FILE_BYTES
        );
        Ok(())
    }

    #[test]
    fn summary_stats_compute_median_p95_min_max() {
        let stats = compute_summary(vec![30.0, 10.0, 20.0]);
        assert!((stats.min - 10.0).abs() < 1e-9);
        assert!((stats.median - 20.0).abs() < 1e-9);
        assert!((stats.max - 30.0).abs() < 1e-9);
        assert!((stats.p95 - 29.0).abs() < 1e-9);
    }

    #[tokio::test]
    async fn small_collection_round_trip_smoke_50_files() -> Result<()> {
        let cfg = Config {
            workload: WorkloadKind::Small,
            small_count: 50,
            cc: CongestionKind::Cubic,
            tuned_windows: true,
            runs: 1,
            ..Config::default()
        };
        let specs = build_workload_specs(&cfg)?;
        let metrics = run_once(1, &cfg, &specs).await?;
        assert_eq!(metrics.files, 50);
        assert_eq!(metrics.bytes, 50 * SMALL_FILE_BYTES);
        assert!(metrics.transfer_mb_s > 0.0);
        assert!(metrics.e2e_mb_s > 0.0);
        Ok(())
    }
}
