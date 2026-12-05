//! Phase 2 Gate G1 benchmark harness (`arc-bench`).
//!
//! Benchmarks `iroh` 1.6 + `iroh-blobs` 0.105 disk-to-disk loopback transfers across
//! `large` (single file), `small` (`N x 4 KiB` collection), and `mixed` (tree collection)
//! workloads, measuring import/hash share, transfer throughput, E2E throughput, and peak `VmHWM`.

use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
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
use serde::Serialize;
use tempfile::TempDir;
use tokio::task::JoinSet;

const KIB: u64 = 1024;
const MIB: u64 = 1024 * 1024;
const SMALL_FILE_BYTES: u64 = 4 * KIB;
const MIXED_LARGE_BYTES: u64 = 32 * MIB;
const MIXED_MEDIUM_BYTES: u64 = MIB;
const MIXED_MEDIUM_COUNT: usize = 10;
const MIXED_SMALL_COUNT: usize = 200;

const DEFAULT_SIZE_MB: u64 = 256;
const DEFAULT_SMALL_COUNT: usize = 5000;
const DEFAULT_RUNS: usize = 3;
const BOUNDED_CONCURRENCY: usize = 32;
const STREAM_RWND_32_MIB: u32 = 32 * 1024 * 1024;
const SEND_WND_64_MIB: u64 = 64 * 1024 * 1024;
const MMAP_THRESHOLD_BYTES: u64 = 64 * KIB;
const FSYNC_THRESHOLD_BYTES: u64 = 64 * KIB;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum WorkloadKind {
    Large,
    Small,
    Mixed,
}

impl WorkloadKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Large => "large",
            Self::Small => "small",
            Self::Mixed => "mixed",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "large" => Ok(Self::Large),
            "small" => Ok(Self::Small),
            "mixed" => Ok(Self::Mixed),
            _ => bail!("invalid --workload value '{value}'; expected large|small|mixed"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum CongestionKind {
    Cubic,
    Bbr,
}

impl CongestionKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Cubic => "cubic",
            Self::Bbr => "bbr",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "cubic" => Ok(Self::Cubic),
            "bbr" => Ok(Self::Bbr),
            _ => bail!("invalid --cc value '{value}'; expected cubic|bbr"),
        }
    }
}

#[derive(Debug, Clone)]
struct Config {
    workload: WorkloadKind,
    size_mb: u64,
    small_count: usize,
    cc: CongestionKind,
    tuned_windows: bool,
    runs: usize,
    json_out: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            workload: WorkloadKind::Large,
            size_mb: DEFAULT_SIZE_MB,
            small_count: DEFAULT_SMALL_COUNT,
            cc: CongestionKind::Cubic,
            tuned_windows: false,
            runs: DEFAULT_RUNS,
            json_out: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkloadFileSpec {
    rel_path: String,
    size_bytes: u64,
}

#[derive(Debug, Clone, Copy, Serialize)]
struct RunMetrics {
    run_index: usize,
    files: usize,
    bytes: u64,
    import_hash_secs: f64,
    transfer_secs: f64,
    export_secs: f64,
    total_wall_secs: f64,
    transfer_mb_s: f64,
    transfer_mib_s: f64,
    e2e_mb_s: f64,
    e2e_mib_s: f64,
    import_hash_share_pct: f64,
    vm_hwm_kib: Option<u64>,
}

#[derive(Clone, Copy)]
struct RunTimings {
    run_index: usize,
    files: usize,
    bytes: u64,
    import_hash_secs: f64,
    transfer_secs: f64,
    export_secs: f64,
    total_wall_secs: f64,
    vm_hwm_kib: Option<u64>,
}

impl RunMetrics {
    #[allow(clippy::cast_precision_loss)]
    fn from_timings(timings: RunTimings) -> Self {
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
struct SummaryStats {
    median: f64,
    p95: f64,
    min: f64,
    max: f64,
}

#[derive(Debug, Serialize)]
struct BenchmarkReport {
    workload: WorkloadKind,
    cc: CongestionKind,
    tuned_windows: bool,
    runs_requested: usize,
    size_mb: u64,
    small_count: usize,
    total_files_per_run: usize,
    total_bytes_per_run: u64,
    runs: Vec<RunMetrics>,
    transfer_mb_s: SummaryStats,
    transfer_mib_s: SummaryStats,
    e2e_mb_s: SummaryStats,
    e2e_mib_s: SummaryStats,
    import_hash_share_pct: SummaryStats,
    peak_vm_hwm_mib: Option<f64>,
}

fn print_usage() {
    println!(
        "Usage: arc-bench [--workload large|small|mixed] [--size-mb <N>] [--small-count <N>] \
         [--cc cubic|bbr] [--tuned-windows] [--runs <N>] [--json-out <path>]"
    );
}

fn parse_args_from<I>(iter: I) -> Result<Option<Config>>
where
    I: IntoIterator<Item = String>,
{
    let mut cfg = Config::default();
    let mut args = iter.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print_usage();
                return Ok(None);
            }
            "--workload" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --workload"))?;
                cfg.workload = WorkloadKind::parse(&raw)?;
            }
            "--size-mb" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --size-mb"))?;
                cfg.size_mb = raw
                    .parse::<u64>()
                    .with_context(|| format!("invalid --size-mb '{raw}'"))?;
                if cfg.size_mb == 0 {
                    bail!("--size-mb must be > 0");
                }
            }
            "--small-count" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --small-count"))?;
                cfg.small_count = raw
                    .parse::<usize>()
                    .with_context(|| format!("invalid --small-count '{raw}'"))?;
                if cfg.small_count == 0 {
                    bail!("--small-count must be > 0");
                }
            }
            "--cc" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --cc"))?;
                cfg.cc = CongestionKind::parse(&raw)?;
            }
            "--tuned-windows" => {
                cfg.tuned_windows = true;
            }
            "--runs" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --runs"))?;
                cfg.runs = raw
                    .parse::<usize>()
                    .with_context(|| format!("invalid --runs '{raw}'"))?;
                if cfg.runs == 0 {
                    bail!("--runs must be > 0");
                }
            }
            "--json-out" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --json-out"))?;
                if raw.is_empty() {
                    bail!("--json-out path must not be empty");
                }
                cfg.json_out = Some(PathBuf::from(raw));
            }
            other => bail!("unknown argument '{other}'; pass --help for usage"),
        }
    }

    Ok(Some(cfg))
}

fn build_workload_specs(cfg: &Config) -> Result<Vec<WorkloadFileSpec>> {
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

fn total_spec_bytes(specs: &[WorkloadFileSpec]) -> Result<u64> {
    let mut total: u64 = 0;
    for spec in specs {
        total = total
            .checked_add(spec.size_bytes)
            .ok_or_else(|| anyhow!("total workload bytes overflows u64"))?;
    }
    Ok(total)
}

fn build_transport_config(cc: CongestionKind, tuned_windows: bool) -> QuicTransportConfig {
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

/// Fills `buf` with non-compressible pseudo-random bytes using `SplitMix64` and writes `total_bytes`.
fn write_random_file(path: &Path, total_bytes: u64, seed: u64, scratch: &mut [u8]) -> Result<()> {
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

fn generate_workload_files(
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

/// Reads `VmHWM` (peak RSS in KiB) from `/proc/self/status` on Linux.
fn read_vm_hwm_kib() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let num_str = rest.split_whitespace().next()?;
            return num_str.parse::<u64>().ok();
        }
    }
    None
}

async fn bind_loopback_pair(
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

async fn verify_blake3_files(expected: Vec<(PathBuf, [u8; 32], u64)>) -> Result<()> {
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

async fn stage_large(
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

async fn stage_collection(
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

async fn download_payload(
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

async fn export_large(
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

struct ExportedEntry {
    path: PathBuf,
    hash_bytes: [u8; 32],
    expected_size: u64,
    exported_bytes: u64,
}

async fn export_collection(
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

async fn run_once(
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
fn compute_summary(mut values: Vec<f64>) -> SummaryStats {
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
fn percentile_sorted(sorted: &[f64], quantile: f64) -> f64 {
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
fn build_report(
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

#[allow(clippy::cast_precision_loss)]
async fn execute_benchmark(cfg: &Config) -> Result<BenchmarkReport> {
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

fn write_json_report(path: &Path, report: &BenchmarkReport) -> Result<()> {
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

#[tokio::main]
async fn main() -> Result<()> {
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
