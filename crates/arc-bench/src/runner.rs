//! Running one transfer over a loopback transport pair.

use super::{
    BenchmarkReport, Config, CongestionKind, KIB, MIB, RunMetrics, RunTimings, SEND_WND_64_MIB,
    STREAM_RWND_32_MIB, WorkloadFileSpec, WorkloadKind, build_report, build_workload_specs,
    generate_workload_files, total_spec_bytes,
};
use anyhow::{Context, Result, anyhow, bail};
use arc_safety::sanitize_rel_path;
use iroh::{
    Endpoint, EndpointId,
    address_lookup::memory::MemoryLookup,
    endpoint::{QuicTransportConfig, VarInt, presets},
    protocol::Router,
};
use iroh_blobs::{
    BlobFormat, BlobsProtocol, Hash, HashAndFormat,
    api::{
        Store,
        blobs::{AddPathOptions, ExportOptions},
        downloader::{Downloader, Shuffled},
        proto::{ExportMode, ImportMode},
    },
    format::collection::Collection,
    store::fs::FsStore,
};
use noq_proto::congestion::{Bbr3Config, CubicConfig};
use std::{
    collections::BTreeSet,
    fs::{self},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use tempfile::TempDir;
use tokio::task::JoinSet;

pub(super) const BOUNDED_CONCURRENCY: usize = 32;

pub(super) const MMAP_THRESHOLD_BYTES: u64 = 64 * KIB;

pub(super) const FSYNC_THRESHOLD_BYTES: u64 = 64 * KIB;

pub(super) fn build_transport_config(
    cc: CongestionKind,
    tuned_windows: bool,
) -> QuicTransportConfig {
    let mut builder = QuicTransportConfig::builder();
    match cc {
        CongestionKind::Cubic => {
            builder = builder.congestion_controller_factory(Arc::new(CubicConfig::default()));
        }
        CongestionKind::Bbr => {
            builder = builder.congestion_controller_factory(Arc::new(Bbr3Config::default()));
        }
    }
    if tuned_windows {
        builder = builder
            .stream_receive_window(VarInt::from_u32(STREAM_RWND_32_MIB))
            .send_window(SEND_WND_64_MIB);
    }
    builder.build()
}

/// Reads `VmHWM` (peak RSS in KiB) from `/proc/self/status` on Linux.
pub(super) fn read_vm_hwm_kib() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let num_str = rest.split_whitespace().next()?;
            return num_str.parse::<u64>().ok();
        }
    }
    None
}

pub(super) async fn bind_loopback_pair(
    cc: CongestionKind,
    tuned_windows: bool,
    sender_store: &FsStore,
) -> Result<(Router, Endpoint)> {
    let transport_cfg = build_transport_config(cc, tuned_windows);
    let sender_ep = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .map_err(|err| anyhow!("sender bind_addr: {err:?}"))?
        .transport_config(transport_cfg.clone())
        .bind()
        .await
        .map_err(|err| anyhow!("bind sender endpoint: {err:?}"))?;

    let blobs = BlobsProtocol::new(sender_store, None);
    let router = Router::builder(sender_ep)
        .accept(iroh_blobs::ALPN, blobs)
        .spawn();

    let lookup = MemoryLookup::new();
    lookup.add_endpoint_info(router.endpoint().addr());
    let recv_ep = Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .map_err(|err| anyhow!("recv bind_addr: {err:?}"))?
        .address_lookup(lookup)
        .transport_config(transport_cfg)
        .bind()
        .await
        .map_err(|err| anyhow!("bind recv endpoint: {err:?}"))?;

    Ok((router, recv_ep))
}

pub(super) async fn verify_blake3_files(expected: Vec<(PathBuf, [u8; 32], u64)>) -> Result<()> {
    tokio::task::spawn_blocking(move || -> Result<()> {
        for (path, expected_hash, expected_size) in expected {
            let meta = fs::metadata(&path)
                .with_context(|| format!("stat exported file {}", path.display()))?;
            if meta.len() != expected_size {
                bail!(
                    "size mismatch for {}: expected {}, got {}",
                    path.display(),
                    expected_size,
                    meta.len()
                );
            }
            let actual_hash = if meta.len() >= MMAP_THRESHOLD_BYTES {
                let mut hasher = blake3::Hasher::new();
                hasher
                    .update_mmap_rayon(&path)
                    .with_context(|| format!("blake3 mmap {}", path.display()))?;
                hasher.finalize()
            } else {
                let bytes = fs::read(&path)
                    .with_context(|| format!("read exported file {}", path.display()))?;
                blake3::hash(&bytes)
            };
            if actual_hash != expected_hash {
                bail!("BLAKE3 verification mismatch for {}", path.display());
            }
        }
        Ok(())
    })
    .await
    .context("verify task join")?
}

pub(super) async fn stage_large(
    sender_store: &FsStore,
    src_dir: &Path,
    spec: &WorkloadFileSpec,
) -> Result<Hash> {
    let safe_rel = sanitize_rel_path(&spec.rel_path)
        .map_err(|err| anyhow!("invalid rel path '{}': {err}", spec.rel_path))?;
    let abs_path = src_dir.join(safe_rel);
    let tag_info = sender_store
        .blobs()
        .add_path_with_opts(AddPathOptions {
            path: abs_path,
            format: BlobFormat::Raw,
            mode: ImportMode::TryReference,
        })
        .with_tag()
        .await
        .map_err(|err| anyhow!("sender add_path_with_opts: {err:?}"))?;
    Ok(tag_info.hash)
}

pub(super) async fn stage_collection(
    sender_store: &FsStore,
    src_dir: &Path,
    specs: &[WorkloadFileSpec],
) -> Result<Hash> {
    let mut join_set = JoinSet::new();
    let mut imported = Vec::with_capacity(specs.len());

    for (idx, spec) in specs.iter().enumerate() {
        while join_set.len() >= BOUNDED_CONCURRENCY {
            let item = join_set
                .join_next()
                .await
                .ok_or_else(|| anyhow!("import JoinSet unexpectedly empty"))?
                .context("import task join")??;
            imported.push(item);
        }

        let safe_rel = sanitize_rel_path(&spec.rel_path)
            .map_err(|err| anyhow!("invalid rel path '{}': {err}", spec.rel_path))?;
        let abs_path = src_dir.join(safe_rel);
        let rel_name = spec.rel_path.clone();
        let store = sender_store.clone();

        join_set.spawn(async move {
            let temp_tag = store
                .blobs()
                .add_path_with_opts(AddPathOptions {
                    path: abs_path,
                    format: BlobFormat::Raw,
                    mode: ImportMode::TryReference,
                })
                .temp_tag()
                .await
                .map_err(|err| anyhow!("sender import '{rel_name}': {err:?}"))?;
            Ok::<_, anyhow::Error>((idx, rel_name, temp_tag))
        });
    }

    while let Some(res) = join_set.join_next().await {
        imported.push(res.context("import task join")??);
    }

    imported.sort_by_key(|(idx, _, _)| *idx);

    let mut collection = Collection::default();
    let mut temp_tags = Vec::with_capacity(imported.len());
    for (_, rel_name, tt) in imported {
        collection.push(rel_name, tt.hash());
        temp_tags.push(tt);
    }

    let store_ref: &Store = sender_store;
    let col_tag = collection
        .store(store_ref)
        .await
        .map_err(|err| anyhow!("store collection: {err:?}"))?;
    sender_store
        .tags()
        .create(col_tag.hash_and_format())
        .await
        .map_err(|err| anyhow!("pin collection tag: {err:?}"))?;

    let root_hash = col_tag.hash();
    drop(col_tag);
    drop(temp_tags);
    Ok(root_hash)
}

pub(super) async fn download_payload(
    downloader: &Downloader,
    workload: WorkloadKind,
    root_hash: Hash,
    sender_id: EndpointId,
) -> Result<()> {
    let request = match workload {
        WorkloadKind::Large => HashAndFormat::raw(root_hash),
        WorkloadKind::Small | WorkloadKind::Mixed => HashAndFormat::hash_seq(root_hash),
    };
    downloader
        .download(request, Shuffled::new(vec![sender_id]))
        .await
        .map_err(|err| anyhow!("download failed: {err:?}"))
}

pub(super) async fn export_large(
    recv_store: &FsStore,
    root_hash: Hash,
    dst_dir: &Path,
    spec: &WorkloadFileSpec,
) -> Result<Vec<(PathBuf, [u8; 32], u64)>> {
    let safe_rel = sanitize_rel_path(&spec.rel_path)
        .map_err(|err| anyhow!("invalid rel path '{}': {err}", spec.rel_path))?;
    let dst_path = dst_dir.join(safe_rel);
    if let Some(parent) = dst_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create export parent {}", parent.display()))?;
    }

    let exported_bytes = recv_store
        .blobs()
        .export_with_opts(ExportOptions {
            hash: root_hash,
            mode: ExportMode::Copy,
            target: dst_path.clone(),
        })
        .finish()
        .await
        .map_err(|err| anyhow!("receiver export: {err:?}"))?;

    if exported_bytes != spec.size_bytes {
        bail!(
            "exported byte count mismatch: expected {}, got {}",
            spec.size_bytes,
            exported_bytes
        );
    }

    Ok(vec![(dst_path, *root_hash.as_bytes(), spec.size_bytes)])
}

pub(super) struct ExportedEntry {
    pub(super) path: PathBuf,
    pub(super) hash_bytes: [u8; 32],
    pub(super) expected_size: u64,
    pub(super) exported_bytes: u64,
}

pub(super) async fn export_collection(
    recv_store: &FsStore,
    root_hash: Hash,
    dst_dir: &Path,
    specs: &[WorkloadFileSpec],
    expected_total_bytes: u64,
) -> Result<Vec<(PathBuf, [u8; 32], u64)>> {
    let store_ref: &Store = recv_store;
    let collection = Collection::load(root_hash, store_ref)
        .await
        .map_err(|err| anyhow!("load collection: {err:?}"))?;

    let entries: Vec<(String, Hash)> = collection.into_iter().collect();
    if entries.len() != specs.len() {
        bail!(
            "collection entry count mismatch: expected {}, got {}",
            specs.len(),
            entries.len()
        );
    }

    let mut targets = Vec::with_capacity(entries.len());
    let mut parent_dirs = BTreeSet::new();
    for ((raw_name, blob_hash), spec) in entries.into_iter().zip(specs.iter()) {
        if raw_name != spec.rel_path {
            bail!(
                "collection entry name mismatch: expected '{}', got '{}'",
                spec.rel_path,
                raw_name
            );
        }
        let safe_rel = sanitize_rel_path(&raw_name)
            .map_err(|err| anyhow!("invalid exported rel path '{raw_name}': {err}"))?;
        let dst_path = dst_dir.join(safe_rel);
        if let Some(parent) = dst_path.parent() {
            parent_dirs.insert(parent.to_path_buf());
        }
        targets.push((dst_path, blob_hash, spec.size_bytes));
    }

    for dir in parent_dirs {
        fs::create_dir_all(&dir).with_context(|| format!("create export dir {}", dir.display()))?;
    }

    let mut join_set: JoinSet<Result<ExportedEntry>> = JoinSet::new();
    let mut total_exported: u64 = 0;
    let mut verify_targets = Vec::with_capacity(targets.len());

    let mut record_entry = |res: Result<ExportedEntry>| -> Result<()> {
        let entry = res?;
        if entry.exported_bytes != entry.expected_size {
            bail!(
                "exported byte count mismatch for {}: expected {}, got {}",
                entry.path.display(),
                entry.expected_size,
                entry.exported_bytes
            );
        }
        total_exported = total_exported.saturating_add(entry.exported_bytes);
        verify_targets.push((entry.path, entry.hash_bytes, entry.expected_size));
        Ok(())
    };

    for (dst_path, blob_hash, expected_size) in targets {
        while join_set.len() >= BOUNDED_CONCURRENCY {
            let joined = join_set
                .join_next()
                .await
                .ok_or_else(|| anyhow!("export JoinSet unexpectedly empty"))?
                .context("export task join")?;
            record_entry(joined)?;
        }

        let store = recv_store.clone();
        join_set.spawn(async move {
            let exported_bytes = store
                .blobs()
                .export_with_opts(ExportOptions {
                    hash: blob_hash,
                    mode: ExportMode::Copy,
                    target: dst_path.clone(),
                })
                .finish()
                .await
                .map_err(|err| anyhow!("export {}: {err:?}", dst_path.display()))?;
            Ok(ExportedEntry {
                path: dst_path,
                hash_bytes: *blob_hash.as_bytes(),
                expected_size,
                exported_bytes,
            })
        });
    }

    while let Some(res) = join_set.join_next().await {
        record_entry(res.context("export task join")?)?;
    }

    if total_exported != expected_total_bytes {
        bail!(
            "total exported bytes mismatch: expected {expected_total_bytes}, got {total_exported}"
        );
    }

    Ok(verify_targets)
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
    let recv_store = FsStore::load(&recv_store_dir)
        .await
        .map_err(|err| anyhow!("load recv FsStore: {err:?}"))?;

    let (router, recv_ep) = bind_loopback_pair(cfg.cc, cfg.tuned_windows, &sender_store).await?;
    let sender_id = router.endpoint().id();
    let downloader = Downloader::new(&recv_store, &recv_ep);

    let total_start = Instant::now();

    let import_start = Instant::now();
    let root_hash = match cfg.workload {
        WorkloadKind::Large => {
            let first = specs
                .first()
                .ok_or_else(|| anyhow!("large workload missing spec"))?;
            stage_large(&sender_store, &src_dir, first).await?
        }
        WorkloadKind::Small | WorkloadKind::Mixed => {
            stage_collection(&sender_store, &src_dir, specs).await?
        }
    };
    let import_hash_secs = import_start.elapsed().as_secs_f64();

    let transfer_start = Instant::now();
    download_payload(&downloader, cfg.workload, root_hash, sender_id).await?;
    let transfer_secs = transfer_start.elapsed().as_secs_f64();

    let export_start = Instant::now();
    let verify_targets = match cfg.workload {
        WorkloadKind::Large => {
            let first = specs
                .first()
                .ok_or_else(|| anyhow!("large workload missing spec"))?;
            export_large(&recv_store, root_hash, &dst_dir, first).await?
        }
        WorkloadKind::Small | WorkloadKind::Mixed => {
            export_collection(&recv_store, root_hash, &dst_dir, specs, total_bytes).await?
        }
    };
    let export_secs = export_start.elapsed().as_secs_f64();
    let total_wall_secs = total_start.elapsed().as_secs_f64();

    verify_blake3_files(verify_targets).await?;
    let vm_hwm_kib = read_vm_hwm_kib();

    downloader
        .wait_idle()
        .await
        .map_err(|err| anyhow!("downloader wait_idle: {err:?}"))?;
    router
        .shutdown()
        .await
        .map_err(|err| anyhow!("router shutdown: {err:?}"))?;
    recv_ep.close().await;
    // `Router::shutdown` already invokes `BlobsProtocol::shutdown()`, closing `sender_store`.
    drop(sender_store);
    recv_store
        .shutdown()
        .await
        .map_err(|err| anyhow!("recv store shutdown: {err:?}"))?;

    Ok(RunMetrics::from_timings(RunTimings {
        run_index,
        files: specs.len(),
        bytes: total_bytes,
        import_hash_secs,
        transfer_secs,
        export_secs,
        total_wall_secs,
        vm_hwm_kib,
    }))
}

#[allow(clippy::cast_precision_loss)]
pub(super) async fn execute_benchmark(cfg: &Config) -> Result<BenchmarkReport> {
    let specs = build_workload_specs(cfg)?;
    let total_bytes = total_spec_bytes(&specs)?;
    let payload_mib = (total_bytes as f64) / (MIB as f64);
    let payload_decimal_mb = (total_bytes as f64) / 1_000_000.0;

    println!(
        "arc-bench: workload={}, files={}, payload={:.2} MiB ({:.2} MB, {} bytes), cc={}, tuned_windows={}, runs={}",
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
        let m = run_once(idx, cfg, &specs).await?;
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
    let peak_str = report
        .peak_vm_hwm_mib
        .map_or_else(|| "n/a".to_owned(), |m| format!("{m:.1} MiB"));

    println!(
        "summary (workload={}, cc={}, tuned_windows={}, runs={}):",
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

    Ok(report)
}
