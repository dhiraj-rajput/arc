//! Local loopback benchmark RPC handler (`"benchmark.run"`).

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use arc_core::{ArcEngine, CoreEvent, EventSink, RealFs, SystemClock};
use arc_ipc::{
    BenchmarkParams, BenchmarkResult, BenchmarkRunMetrics, JsonRpcId, RPC_INTERNAL_ERROR,
    RPC_INVALID_PARAMS,
};
use arc_storage::ArcStore;
use arc_transport_iroh::{CongestionControllerKind, IrohConfig, IrohTransport, MdnsMode};
use tempfile::TempDir;

use super::{err_response, ok_response, parse_optional_params};

const MIB: u64 = 1024 * 1024;
const SMALL_FILE_BYTES: u64 = 4 * 1024;
const DEFAULT_SIZE_MB: u32 = 32;
const MAX_SIZE_MB: u32 = 256;
const DEFAULT_SMALL_COUNT: u32 = 200;
const MAX_SMALL_COUNT: u32 = 2_000;
const DEFAULT_RUNS: u32 = 3;
const MAX_RUNS: u32 = 10;

#[derive(Debug, Clone, Copy)]
enum BenchWorkload {
    Large,
    Small,
    Mixed,
}

impl BenchWorkload {
    const fn label(self) -> &'static str {
        match self {
            Self::Large => "large",
            Self::Small => "small",
            Self::Mixed => "mixed",
        }
    }
}

#[derive(Debug, Default)]
struct NoopSink;

impl EventSink for NoopSink {
    fn emit(&self, _event: CoreEvent) {}
}

struct ParsedBench {
    workload: BenchWorkload,
    size_mb: u32,
    small_count: u32,
    runs: u32,
    cc: CongestionControllerKind,
    cc_label: &'static str,
}

fn parse_bench_params(params: &BenchmarkParams) -> Result<ParsedBench, String> {
    let workload = match params.workload.as_deref().unwrap_or("large") {
        "large" => BenchWorkload::Large,
        "small" => BenchWorkload::Small,
        "mixed" => BenchWorkload::Mixed,
        other => {
            return Err(format!(
                "invalid workload `{other}` (expected large|small|mixed)"
            ));
        }
    };
    let size_mb = params.size_mb.unwrap_or(DEFAULT_SIZE_MB);
    if size_mb == 0 || size_mb > MAX_SIZE_MB {
        return Err(format!("sizeMb must be between 1 and {MAX_SIZE_MB}"));
    }
    let small_count = params.small_count.unwrap_or(DEFAULT_SMALL_COUNT);
    if small_count == 0 || small_count > MAX_SMALL_COUNT {
        return Err(format!(
            "smallCount must be between 1 and {MAX_SMALL_COUNT}"
        ));
    }
    let runs = params.runs.unwrap_or(DEFAULT_RUNS);
    if runs == 0 || runs > MAX_RUNS {
        return Err(format!("runs must be between 1 and {MAX_RUNS}"));
    }
    let (cc, cc_label) = match params.cc.as_deref().unwrap_or("cubic") {
        "cubic" => (CongestionControllerKind::Cubic, "cubic"),
        "bbr" => (CongestionControllerKind::Bbr, "bbr"),
        other => return Err(format!("invalid cc `{other}` (expected cubic|bbr)")),
    };
    Ok(ParsedBench {
        workload,
        size_mb,
        small_count,
        runs,
        cc,
        cc_label,
    })
}

fn write_pseudo_random_file(path: &Path, total_bytes: u64, seed: u64) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = File::create(path)?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    let mut buf = vec![0_u8; 64 * 1024];
    let mut state = seed ^ 0x9E37_79B9_7F4A_7C15;
    let mut remaining = total_bytes;

    while remaining > 0 {
        let take_u64 = remaining.min(u64::try_from(buf.len()).unwrap_or(u64::MAX));
        let take = usize::try_from(take_u64).unwrap_or(buf.len());
        for word in buf[..take].as_chunks_mut::<8>().0 {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            word.copy_from_slice(&z.to_le_bytes());
        }
        writer.write_all(&buf[..take])?;
        remaining = remaining.saturating_sub(take_u64);
    }
    writer.flush()
}

fn generate_workload(src_dir: &Path, cfg: &ParsedBench, seed: u64) -> std::io::Result<(u32, u64)> {
    match cfg.workload {
        BenchWorkload::Large => {
            let bytes = u64::from(cfg.size_mb).saturating_mul(MIB);
            write_pseudo_random_file(&src_dir.join("payload.bin"), bytes, seed)?;
            Ok((1, bytes))
        }
        BenchWorkload::Small => {
            for idx in 0..cfg.small_count {
                let p = src_dir.join(format!("small/file_{idx:05}.bin"));
                write_pseudo_random_file(&p, SMALL_FILE_BYTES, seed.wrapping_add(u64::from(idx)))?;
            }
            let total = u64::from(cfg.small_count).saturating_mul(SMALL_FILE_BYTES);
            Ok((cfg.small_count, total))
        }
        BenchWorkload::Mixed => {
            let large_bytes = 8 * MIB;
            let med_bytes = MIB;
            write_pseudo_random_file(&src_dir.join("large/archive.bin"), large_bytes, seed)?;
            for idx in 0_u32..4 {
                write_pseudo_random_file(
                    &src_dir.join(format!("medium/pack_{idx:02}.bin")),
                    med_bytes,
                    seed.wrapping_add(u64::from(idx).saturating_add(1)),
                )?;
            }
            for idx in 0_u32..40 {
                write_pseudo_random_file(
                    &src_dir.join(format!("small/chunk_{idx:03}.bin")),
                    SMALL_FILE_BYTES,
                    seed.wrapping_add(u64::from(idx).saturating_add(100)),
                )?;
            }
            let total = large_bytes
                .saturating_add(4 * med_bytes)
                .saturating_add(40 * SMALL_FILE_BYTES);
            Ok((45, total))
        }
    }
}

fn loopback_config(data_dir: &Path, cc: CongestionControllerKind) -> IrohConfig {
    let mut cfg = IrohConfig::lan_only(data_dir);
    cfg.mdns = MdnsMode::Off;
    cfg.loopback_only = true;
    cfg.tuned_quic_windows = true;
    cfg.congestion_controller = cc;
    cfg
}

type BenchEngine = ArcEngine<IrohTransport, IrohTransport, SystemClock, RealFs, NoopSink>;

#[allow(clippy::cast_precision_loss)]
async fn execute_bench_transfer(
    run_index: u32,
    files: u32,
    total_bytes: u64,
    send_paths: &[std::path::PathBuf],
    dst_dir: &Path,
    sender_engine: &BenchEngine,
    recv_engine: &BenchEngine,
) -> Result<BenchmarkRunMetrics, String> {
    let total_start = Instant::now();
    let stage_start = Instant::now();
    let send_outcome = sender_engine
        .send(send_paths, None, None, true)
        .await
        .map_err(|e| format!("benchmark send failed: {e}"))?;
    let stage_elapsed = stage_start.elapsed();
    let ticket = send_outcome
        .ticket
        .ok_or_else(|| "benchmark send returned no ticket".to_owned())?;

    let transfer_start = Instant::now();
    let get_outcome = recv_engine
        .get_by_ticket(&ticket, dst_dir)
        .await
        .map_err(|e| format!("benchmark get failed: {e}"))?;
    let transfer_elapsed = transfer_start.elapsed();
    let total_elapsed = total_start.elapsed();

    if get_outcome.bytes_received != total_bytes {
        return Err(format!(
            "benchmark byte mismatch: expected {total_bytes}, got {}",
            get_outcome.bytes_received
        ));
    }

    let mb_dec = (total_bytes as f64) / 1_000_000.0;
    let transfer_secs = transfer_elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
    let total_secs = total_elapsed.as_secs_f64().max(f64::MIN_POSITIVE);

    Ok(BenchmarkRunMetrics {
        run_index,
        files,
        bytes: total_bytes,
        stage_ms: u64::try_from(stage_elapsed.as_millis()).unwrap_or(u64::MAX),
        transfer_ms: u64::try_from(transfer_elapsed.as_millis()).unwrap_or(u64::MAX),
        total_ms: u64::try_from(total_elapsed.as_millis()).unwrap_or(u64::MAX),
        transfer_mb_s: mb_dec / transfer_secs,
        e2e_mb_s: mb_dec / total_secs,
    })
}

async fn run_single_iteration(
    run_index: u32,
    cfg: &ParsedBench,
) -> Result<BenchmarkRunMetrics, String> {
    let tmp = TempDir::new().map_err(|e| format!("create benchmark tempdir: {e}"))?;
    let src_dir = tmp.path().join("src");
    let dst_dir = tmp.path().join("dst");
    let sender_data = tmp.path().join("sender-data");
    let recv_data = tmp.path().join("recv-data");
    fs::create_dir_all(&src_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&dst_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&sender_data).map_err(|e| e.to_string())?;
    fs::create_dir_all(&recv_data).map_err(|e| e.to_string())?;

    let src_clone = src_dir.clone();
    let workload = cfg.workload;
    let size_mb = cfg.size_mb;
    let small_count = cfg.small_count;
    let seed = u64::from(run_index).saturating_add(1);
    let (files, total_bytes) = tokio::task::spawn_blocking(move || {
        let local_cfg = ParsedBench {
            workload,
            size_mb,
            small_count,
            runs: 1,
            cc: CongestionControllerKind::Cubic,
            cc_label: "cubic",
        };
        generate_workload(&src_clone, &local_cfg, seed)
    })
    .await
    .map_err(|e| format!("workload generator join: {e}"))?
    .map_err(|e| format!("generate workload: {e}"))?;

    let sender_store = Arc::new(
        ArcStore::open(sender_data.join("arc.redb")).map_err(|e| format!("sender store: {e}"))?,
    );
    let recv_store = Arc::new(
        ArcStore::open(recv_data.join("arc.redb")).map_err(|e| format!("recv store: {e}"))?,
    );

    let sender_transport = IrohTransport::bind_with_store(
        loopback_config(&sender_data, cfg.cc),
        Arc::clone(&sender_store),
    )
    .await
    .map_err(|e| format!("bind sender transport: {e}"))?;

    let recv_transport = match IrohTransport::bind_with_store(
        loopback_config(&recv_data, cfg.cc),
        Arc::clone(&recv_store),
    )
    .await
    {
        Ok(t) => t,
        Err(e) => {
            let _ = sender_transport.shutdown().await;
            return Err(format!("bind recv transport: {e}"));
        }
    };
    recv_transport.add_peer_addr(sender_transport.endpoint_addr());

    let sender_engine = ArcEngine::new(
        sender_transport.clone(),
        sender_transport.clone(),
        SystemClock,
        RealFs,
        NoopSink,
    )
    .with_store(sender_store);
    let recv_engine = ArcEngine::new(
        recv_transport.clone(),
        recv_transport.clone(),
        SystemClock,
        RealFs,
        NoopSink,
    )
    .with_store(recv_store);

    let send_paths = match cfg.workload {
        BenchWorkload::Large => vec![src_dir.join("payload.bin")],
        BenchWorkload::Small | BenchWorkload::Mixed => vec![src_dir.clone()],
    };

    let run_res = execute_bench_transfer(
        run_index,
        files,
        total_bytes,
        &send_paths,
        &dst_dir,
        &sender_engine,
        &recv_engine,
    )
    .await;

    let _ = recv_transport.shutdown().await;
    let _ = sender_transport.shutdown().await;
    run_res
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn median_and_p95(mut vals: Vec<f64>) -> (f64, f64) {
    if vals.is_empty() {
        return (0.0, 0.0);
    }
    vals.sort_by(f64::total_cmp);
    let len = vals.len();
    let mid = len / 2;
    let median = if len % 2 == 1 {
        vals[mid]
    } else {
        f64::midpoint(vals[mid.saturating_sub(1)], vals[mid])
    };
    let last_idx = len.saturating_sub(1);
    let pos = 0.95 * (last_idx as f64);
    let lo = (pos.floor() as usize).min(last_idx);
    let hi = (pos.ceil() as usize).min(last_idx);
    let p95 = if lo == hi {
        vals[lo]
    } else {
        let frac = pos - (lo as f64);
        vals[lo] + frac * (vals[hi] - vals[lo])
    };
    (median, p95)
}

pub(super) async fn handle_benchmark_run(
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: BenchmarkParams = match parse_optional_params(&id, "benchmark.run", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let cfg = match parse_bench_params(&parsed) {
        Ok(c) => c,
        Err(msg) => return err_response(Some(id), RPC_INVALID_PARAMS, &msg),
    };

    let mut runs = Vec::with_capacity(usize::try_from(cfg.runs).unwrap_or(1));
    for idx in 1..=cfg.runs {
        match run_single_iteration(idx, &cfg).await {
            Ok(m) => runs.push(m),
            Err(msg) => return err_response(Some(id), RPC_INTERNAL_ERROR, &msg),
        }
    }

    let files_per_run = runs.first().map_or(0, |r| r.files);
    let bytes_per_run = runs.first().map_or(0, |r| r.bytes);
    let (median_transfer_mb_s, p95_transfer_mb_s) =
        median_and_p95(runs.iter().map(|r| r.transfer_mb_s).collect());
    let (median_e2e_mb_s, p95_e2e_mb_s) = median_and_p95(runs.iter().map(|r| r.e2e_mb_s).collect());

    ok_response(
        id,
        BenchmarkResult {
            workload: cfg.workload.label().to_owned(),
            cc: cfg.cc_label.to_owned(),
            files_per_run,
            bytes_per_run,
            median_transfer_mb_s,
            p95_transfer_mb_s,
            median_e2e_mb_s,
            p95_e2e_mb_s,
            runs,
        },
    )
}
