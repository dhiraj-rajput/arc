//! Benchmark orchestration with guaranteed router and store teardown on mid-run errors.

use std::{fs, path::Path, time::Instant};

use anyhow::{Context, Result, anyhow};
use iroh::EndpointId;
use iroh_blobs::{api::downloader::Downloader, store::fs::FsStore};
use tempfile::TempDir;

use super::{
    BenchmarkReport, Config, MIB, RunMetrics, RunTimings, StackKind, WorkloadFileSpec,
    WorkloadKind,
    arc_stack::run_arc_once,
    build_report, build_workload_specs,
    export::{export_collection, export_large, verify_blake3_files},
    generate_workload_files,
    stage::{stage_collection, stage_large},
    total_spec_bytes,
    transport::{bind_loopback_pair, download_payload, read_vm_hwm_kib},
};

#[allow(clippy::too_many_arguments)]
async fn run_transfer_body(
    run_index: usize,
    cfg: &Config,
    specs: &[WorkloadFileSpec],
    total_bytes: u64,
    src_dir: &Path,
    dst_dir: &Path,
    sender_store: &FsStore,
    recv_store: &FsStore,
    downloader: &Downloader,
    sender_id: EndpointId,
) -> Result<RunTimings> {
    let total_start = Instant::now();

    let import_start = Instant::now();
    let root_hash = match cfg.workload {
        WorkloadKind::Large => {
            let first = specs
                .first()
                .ok_or_else(|| anyhow!("large workload missing spec"))?;
            stage_large(sender_store, src_dir, first).await?
        }
        WorkloadKind::Small | WorkloadKind::Mixed => {
            stage_collection(sender_store, src_dir, specs).await?
        }
    };
    let import_hash_secs = import_start.elapsed().as_secs_f64();

    let transfer_start = Instant::now();
    download_payload(downloader, cfg.workload, root_hash, sender_id).await?;
    let transfer_secs = transfer_start.elapsed().as_secs_f64();

    let export_start = Instant::now();
    let verify_targets = match cfg.workload {
        WorkloadKind::Large => {
            let first = specs
                .first()
                .ok_or_else(|| anyhow!("large workload missing spec"))?;
            export_large(recv_store, root_hash, dst_dir, first).await?
        }
        WorkloadKind::Small | WorkloadKind::Mixed => {
            export_collection(recv_store, root_hash, dst_dir, specs, total_bytes).await?
        }
    };
    let export_secs = export_start.elapsed().as_secs_f64();
    let total_wall_secs = total_start.elapsed().as_secs_f64();

    verify_blake3_files(verify_targets).await?;
    let vm_hwm_kib = read_vm_hwm_kib();

    Ok(RunTimings {
        run_index,
        files: specs.len(),
        bytes: total_bytes,
        import_hash_secs,
        transfer_secs,
        export_secs,
        total_wall_secs,
        vm_hwm_kib,
    })
}

pub(super) async fn run_once(
    run_index: usize,
    cfg: &Config,
    specs: &[WorkloadFileSpec],
) -> Result<RunMetrics> {
    let total_bytes = total_spec_bytes(specs)?;
    let temp_dir = TempDir::new().context("create temp dir")?;
    let src_dir = temp_dir.path().join("src");
    let dst_dir = temp_dir.path().join("dst");
    let sender_store_dir = temp_dir.path().join("sender-store");
    let recv_store_dir = temp_dir.path().join("recv-store");

    fs::create_dir_all(&src_dir).context("create src_dir")?;
    fs::create_dir_all(&dst_dir).context("create dst_dir")?;

    let run_seed = u64::try_from(run_index).unwrap_or(0).saturating_add(1);
    let src_dir_gen = src_dir.clone();
    let specs_gen = specs.to_vec();
    tokio::task::spawn_blocking(move || {
        generate_workload_files(&src_dir_gen, &specs_gen, run_seed)
    })
    .await
    .context("workload generation task join")??;

    let sender_store = FsStore::load(&sender_store_dir)
        .await
        .map_err(|err| anyhow!("load sender FsStore: {err:?}"))?;
    let recv_store = match FsStore::load(&recv_store_dir).await {
        Ok(store) => store,
        Err(err) => {
            let _ = sender_store.shutdown().await;
            return Err(anyhow!("load recv FsStore: {err:?}"));
        }
    };

    let (router, recv_ep) = match bind_loopback_pair(cfg.cc, cfg.tuned_windows, &sender_store).await
    {
        Ok(pair) => pair,
        Err(err) => {
            let _ = sender_store.shutdown().await;
            let _ = recv_store.shutdown().await;
            return Err(err);
        }
    };
    let sender_id = router.endpoint().id();
    let downloader = Downloader::new(&recv_store, &recv_ep);

    let body_res = run_transfer_body(
        run_index,
        cfg,
        specs,
        total_bytes,
        &src_dir,
        &dst_dir,
        &sender_store,
        &recv_store,
        &downloader,
        sender_id,
    )
    .await;

    // Always tear down router, endpoint, and FsStore even if a mid-run step failed.
    let idle_res = downloader
        .wait_idle()
        .await
        .map_err(|err| anyhow!("downloader wait_idle: {err:?}"));
    let router_res = router
        .shutdown()
        .await
        .map_err(|err| anyhow!("router shutdown: {err:?}"));
    recv_ep.close().await;
    // `Router::shutdown` already invokes `BlobsProtocol::shutdown()`, closing `sender_store`.
    drop(sender_store);
    let recv_store_res = recv_store
        .shutdown()
        .await
        .map_err(|err| anyhow!("recv store shutdown: {err:?}"));

    let timings = body_res?;
    idle_res?;
    router_res?;
    recv_store_res?;

    Ok(RunMetrics::from_timings(timings))
}

#[allow(clippy::cast_precision_loss)]
pub(super) async fn execute_benchmark(cfg: &Config) -> Result<BenchmarkReport> {
    let specs = build_workload_specs(cfg)?;
    let total_bytes = total_spec_bytes(&specs)?;
    let payload_mib = (total_bytes as f64) / (MIB as f64);
    let payload_decimal_mb = (total_bytes as f64) / 1_000_000.0;

    println!(
        "arc-bench: stack={}, workload={}, files={}, payload={:.2} MiB ({:.2} MB, {} bytes), cc={}, tuned_windows={}, runs={}",
        cfg.stack.as_str(),
        cfg.workload.as_str(),
        specs.len(),
        payload_mib,
        payload_decimal_mb,
        total_bytes,
        cfg.cc.as_str(),
        cfg.tuned_windows,
        cfg.runs
    );

    let mut runs = Vec::with_capacity(cfg.runs);
    for idx in 1..=cfg.runs {
        let m = match cfg.stack {
            StackKind::Arc => run_arc_once(idx, cfg, &specs).await?,
            StackKind::RawBlobs => run_once(idx, cfg, &specs).await?,
        };
        let rss_str = m.vm_hwm_kib.map_or_else(
            || "n/a".to_owned(),
            |k| format!("{:.1} MiB", (k as f64) / 1024.0),
        );
        println!(
            "run {}/{}: import={:.3}s transfer={:.3}s ({:.1} MB/s | {:.1} MiB/s) export={:.3}s total={:.3}s (e2e {:.1} MB/s | {:.1} MiB/s) hash_share={:.1}% VmHWM={}",
            m.run_index,
            cfg.runs,
            m.import_hash_secs,
            m.transfer_secs,
            m.transfer_mb_s,
            m.transfer_mib_s,
            m.export_secs,
            m.total_wall_secs,
            m.e2e_mb_s,
            m.e2e_mib_s,
            m.import_hash_share_pct,
            rss_str
        );
        runs.push(m);
    }

    let report = build_report(cfg, &specs, total_bytes, runs);
    print_summary(&report);
    Ok(report)
}

fn print_summary(report: &BenchmarkReport) {
    let peak_str = report
        .peak_vm_hwm_mib
        .map_or_else(|| "n/a".to_owned(), |m| format!("{m:.1} MiB"));

    println!(
        "summary (stack={}, workload={}, cc={}, tuned_windows={}, runs={}):",
        report.stack.as_str(),
        report.workload.as_str(),
        report.cc.as_str(),
        report.tuned_windows,
        report.runs_requested
    );
    println!(
        "  transfer_MB/s : median={:.1} p95={:.1} min={:.1} max={:.1} (MiB/s: median={:.1} p95={:.1} min={:.1} max={:.1})",
        report.transfer_mb_s.median,
        report.transfer_mb_s.p95,
        report.transfer_mb_s.min,
        report.transfer_mb_s.max,
        report.transfer_mib_s.median,
        report.transfer_mib_s.p95,
        report.transfer_mib_s.min,
        report.transfer_mib_s.max,
    );
    println!(
        "  e2e_MB/s      : median={:.1} p95={:.1} min={:.1} max={:.1} (MiB/s: median={:.1} p95={:.1} min={:.1} max={:.1})",
        report.e2e_mb_s.median,
        report.e2e_mb_s.p95,
        report.e2e_mb_s.min,
        report.e2e_mb_s.max,
        report.e2e_mib_s.median,
        report.e2e_mib_s.p95,
        report.e2e_mib_s.min,
        report.e2e_mib_s.max,
    );
    println!(
        "  hash_share_%  : median={:.1}% p95={:.1}% min={:.1}% max={:.1}%",
        report.import_hash_share_pct.median,
        report.import_hash_share_pct.p95,
        report.import_hash_share_pct.min,
        report.import_hash_share_pct.max,
    );
    println!("  peak_VmHWM    : {peak_str}");
}
