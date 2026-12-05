//! Phase 0 Spike 1: Loopback disk-to-disk `iroh` 1.6 + `iroh-blobs` 0.105 transfer benchmark.

use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
    sync::Arc,
    time::Instant,
};

use anyhow::{Context, Result, anyhow, bail};
use iroh::{
    Endpoint,
    address_lookup::memory::MemoryLookup,
    endpoint::{QuicTransportConfig, VarInt, presets},
    protocol::Router,
};
use iroh_blobs::{
    BlobFormat, BlobsProtocol,
    api::{
        blobs::{AddPathOptions, ExportOptions},
        downloader::{Downloader, Shuffled},
        proto::{ExportMode, ImportMode},
    },
    store::fs::FsStore,
};
use iroh_mdns_address_lookup::MdnsAddressLookup;
use noq_proto::congestion::{Bbr3Config, CubicConfig};
use tempfile::TempDir;

const MIB: u64 = 1024 * 1024;
const DEFAULT_SIZE_MB: u64 = 256;
const DEFAULT_RUNS: usize = 3;
const STREAM_RWND_32_MIB: u32 = 32 * 1024 * 1024;
const SEND_WND_64_MIB: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CongestionKind {
    Default,
    Cubic,
    Bbr,
}

impl CongestionKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Cubic => "cubic",
            Self::Bbr => "bbr",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "default" => Ok(Self::Default),
            "cubic" => Ok(Self::Cubic),
            "bbr" => Ok(Self::Bbr),
            _ => bail!("invalid --cc value '{value}'; expected bbr|cubic|default"),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Config {
    size_mb: u64,
    cc: CongestionKind,
    runs: usize,
    tuned_windows: bool,
}

#[derive(Debug, Clone, Copy)]
struct RunMetrics {
    run_index: usize,
    bytes: u64,
    import_hash_secs: f64,
    transfer_secs: f64,
    export_secs: f64,
    total_wall_secs: f64,
    vm_hwm_kib: Option<u64>,
}

impl RunMetrics {
    #[allow(clippy::cast_precision_loss)]
    fn transfer_mib_s(self) -> f64 {
        let mib = (self.bytes as f64) / (MIB as f64);
        mib / self.transfer_secs.max(f64::MIN_POSITIVE)
    }

    #[allow(clippy::cast_precision_loss)]
    fn transfer_mb_s_dec(self) -> f64 {
        let mb = (self.bytes as f64) / 1_000_000.0;
        mb / self.transfer_secs.max(f64::MIN_POSITIVE)
    }

    #[allow(clippy::cast_precision_loss)]
    fn e2e_mib_s(self) -> f64 {
        let mib = (self.bytes as f64) / (MIB as f64);
        mib / self.total_wall_secs.max(f64::MIN_POSITIVE)
    }

    fn hash_share_pct(self) -> f64 {
        (self.import_hash_secs / self.total_wall_secs.max(f64::MIN_POSITIVE)) * 100.0
    }
}

fn parse_args() -> Result<Option<Config>> {
    let mut cfg = Config {
        size_mb: DEFAULT_SIZE_MB,
        cc: CongestionKind::Default,
        runs: DEFAULT_RUNS,
        tuned_windows: false,
    };

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!(
                    "Usage: iroh-bench [--size-mb <N>] [--cc bbr|cubic|default] [--runs <N>] [--tuned-windows]"
                );
                return Ok(None);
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
            "--cc" => {
                let raw = args
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --cc"))?;
                cfg.cc = CongestionKind::parse(&raw)?;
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
            "--tuned-windows" => {
                cfg.tuned_windows = true;
            }
            other => bail!("unknown argument '{other}'; pass --help for usage"),
        }
    }

    Ok(Some(cfg))
}

fn build_transport_config(cc: CongestionKind, tuned_windows: bool) -> QuicTransportConfig {
    let mut builder = QuicTransportConfig::builder();
    match cc {
        CongestionKind::Default => {}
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

/// Writes `total_bytes` of non-compressible pseudo-random data to `path` and syncs to disk.
fn write_random_file(path: &Path, total_bytes: u64, seed: u64) -> Result<()> {
    let file = File::create(path).with_context(|| format!("create {}", path.display()))?;
    let mut writer = BufWriter::with_capacity(1024 * 1024, file);
    let mut state = seed ^ 0x9E37_79B9_7F4A_7C15;
    let mut buf = vec![0_u8; 1024 * 1024];
    let mut remaining = total_bytes;

    while remaining > 0 {
        let chunk_len_u64 = remaining.min(1024 * 1024);
        let chunk_len = usize::try_from(chunk_len_u64).context("chunk_len overflow")?;
        for word in buf[..chunk_len].as_chunks_mut::<8>().0 {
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
            buf[tail_start..chunk_len].copy_from_slice(&state.to_le_bytes()[..rem_tail]);
        }
        writer.write_all(&buf[..chunk_len])?;
        remaining = remaining.saturating_sub(chunk_len_u64);
    }

    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(())
}

/// Reads `VmHWM` (peak RSS in KiB) from `/proc/self/status` on Linux.
fn read_vm_hwm_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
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

async fn verify_blake3_file(path: &Path, expected_hash: &[u8; 32]) -> Result<()> {
    let dst_verify = path.to_path_buf();
    let verified_hash = tokio::task::spawn_blocking(move || -> Result<blake3::Hash> {
        let mut hasher = blake3::Hasher::new();
        hasher
            .update_mmap_rayon(&dst_verify)
            .context("blake3 update_mmap_rayon")?;
        Ok(hasher.finalize())
    })
    .await
    .context("verify task join")??;

    if verified_hash != *expected_hash {
        bail!("BLAKE3 verification mismatch between sender tag and exported file");
    }
    Ok(())
}

async fn run_once(run_index: usize, cfg: Config) -> Result<RunMetrics> {
    let total_bytes = cfg
        .size_mb
        .checked_mul(MIB)
        .ok_or_else(|| anyhow!("size_mb * 1 MiB overflows u64"))?;

    let temp_dir = TempDir::new().context("create temp dir")?;
    let src_path = temp_dir.path().join("payload.bin");
    let dst_path = temp_dir.path().join("received.bin");
    let sender_store_dir = temp_dir.path().join("sender-store");
    let recv_store_dir = temp_dir.path().join("recv-store");

    let run_seed = u64::try_from(run_index).unwrap_or(0).saturating_add(1);
    let src_path_gen = src_path.clone();
    tokio::task::spawn_blocking(move || write_random_file(&src_path_gen, total_bytes, run_seed))
        .await
        .context("random file task join")??;

    let sender_store = FsStore::load(&sender_store_dir)
        .await
        .map_err(|err| anyhow!("load sender FsStore: {err:?}"))?;
    let recv_store = FsStore::load(&recv_store_dir)
        .await
        .map_err(|err| anyhow!("load recv FsStore: {err:?}"))?;

    let (router, recv_ep) = bind_loopback_pair(cfg.cc, cfg.tuned_windows, &sender_store).await?;

    let total_start = Instant::now();

    // 1. Sender import + BLAKE3/Bao outboard hash
    let import_start = Instant::now();
    let tag_info = sender_store
        .blobs()
        .add_path_with_opts(AddPathOptions {
            path: src_path,
            format: BlobFormat::Raw,
            mode: ImportMode::TryReference,
        })
        .with_tag()
        .await
        .map_err(|err| anyhow!("sender add_path_with_opts: {err:?}"))?;
    let import_hash_secs = import_start.elapsed().as_secs_f64();

    // 2. QUIC transfer + Bao streaming verification into receiver FsStore
    let transfer_start = Instant::now();
    let downloader = Downloader::new(&recv_store, &recv_ep);
    downloader
        .download(tag_info.hash, Shuffled::new(vec![router.endpoint().id()]))
        .await
        .map_err(|err| anyhow!("download failed: {err:?}"))?;
    let transfer_secs = transfer_start.elapsed().as_secs_f64();

    // 3. Export from receiver FsStore to final destination file
    let export_start = Instant::now();
    let exported_bytes = recv_store
        .blobs()
        .export_with_opts(ExportOptions {
            hash: tag_info.hash,
            mode: ExportMode::Copy,
            target: dst_path.clone(),
        })
        .finish()
        .await
        .map_err(|err| anyhow!("receiver export: {err:?}"))?;
    let export_secs = export_start.elapsed().as_secs_f64();
    let total_wall_secs = total_start.elapsed().as_secs_f64();

    if exported_bytes != total_bytes {
        bail!("exported byte count mismatch: expected {total_bytes}, got {exported_bytes}");
    }
    verify_blake3_file(&dst_path, tag_info.hash.as_bytes()).await?;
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

    Ok(RunMetrics {
        run_index,
        bytes: total_bytes,
        import_hash_secs,
        transfer_secs,
        export_secs,
        total_wall_secs,
        vm_hwm_kib,
    })
}

/// Compile-time and smoke verification helper for `iroh-mdns-address-lookup` 0.6.1.
#[allow(dead_code)]
fn _verify_mdns_builder_signature(endpoint: &Endpoint) -> Result<MdnsAddressLookup> {
    MdnsAddressLookup::builder()
        .advertise(true)
        .build(endpoint.id())
        .map_err(|err| anyhow!("build mdns lookup: {err:?}"))
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let len = values.len();
    if len == 0 {
        return 0.0;
    }
    let mid = len / 2;
    if len % 2 == 1 {
        values[mid]
    } else {
        f64::midpoint(values[mid.saturating_sub(1)], values[mid])
    }
}

#[allow(clippy::cast_precision_loss)]
#[tokio::main]
async fn main() -> Result<()> {
    let Some(cfg) = parse_args()? else {
        return Ok(());
    };

    println!(
        "iroh-bench: size={} MiB, cc={}, runs={}, tuned_windows={}",
        cfg.size_mb,
        cfg.cc.as_str(),
        cfg.runs,
        cfg.tuned_windows
    );

    let mut results = Vec::with_capacity(cfg.runs);
    for idx in 1..=cfg.runs {
        let m = run_once(idx, cfg).await?;
        let rss_mib = m.vm_hwm_kib.map_or(0.0, |k| (k as f64) / 1024.0);
        println!(
            "run {}/{}: import={:.3}s transfer={:.3}s ({:.1} MiB/s | {:.1} MB/s) export={:.3}s total={:.3}s ({:.1} MiB/s) hash_share={:.1}% VmHWM={:.1} MiB",
            m.run_index,
            cfg.runs,
            m.import_hash_secs,
            m.transfer_secs,
            m.transfer_mib_s(),
            m.transfer_mb_s_dec(),
            m.export_secs,
            m.total_wall_secs,
            m.e2e_mib_s(),
            m.hash_share_pct(),
            rss_mib
        );
        results.push(m);
    }

    let med_xfer_mib_s = median(results.iter().map(|r| r.transfer_mib_s()).collect());
    let med_decimal_mb_s = median(results.iter().map(|r| r.transfer_mb_s_dec()).collect());
    let med_e2e_mib_s = median(results.iter().map(|r| r.e2e_mib_s()).collect());
    let med_hash_share = median(results.iter().map(|r| r.hash_share_pct()).collect());
    let max_hwm_mib = results
        .iter()
        .filter_map(|r| r.vm_hwm_kib)
        .max()
        .map_or(0.0, |k| (k as f64) / 1024.0);

    println!(
        "summary (median over {} runs, cc={}, tuned_windows={}): transfer={:.1} MiB/s ({:.1} MB/s), e2e={:.1} MiB/s, hash_share={:.1}%, max_VmHWM={:.1} MiB",
        cfg.runs,
        cfg.cc.as_str(),
        cfg.tuned_windows,
        med_xfer_mib_s,
        med_decimal_mb_s,
        med_e2e_mib_s,
        med_hash_share,
        max_hwm_mib
    );

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mdns_builder_binds_when_configured() -> Result<()> {
        let ep = Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .map_err(|err| anyhow!("bind_addr: {err:?}"))?
            .bind()
            .await
            .map_err(|err| anyhow!("bind: {err:?}"))?;
        let lookup = MdnsAddressLookup::builder()
            .advertise(false)
            .build(ep.id())
            .map_err(|err| anyhow!("mdns build: {err:?}"))?;
        ep.address_lookup()
            .map_err(|err| anyhow!("address_lookup: {err:?}"))?
            .add(lookup);
        ep.close().await;
        Ok(())
    }
}
