//! Full Arc stack loopback benchmark (`IrohTransport` + `ArcEngine` + `ArcStore` + `RealFs`).

use std::{fs, path::Path, sync::Arc, time::Instant};

use anyhow::{Context, Result, anyhow, bail};
use arc_core::{ArcEngine, CoreEvent, EventSink, RealFs, SystemClock};
use arc_storage::ArcStore;
use arc_transport_iroh::{CongestionControllerKind, IrohConfig, IrohTransport, MdnsMode};
use tempfile::TempDir;

use super::{
    Config, CongestionKind, RunMetrics, RunTimings, WorkloadFileSpec, WorkloadKind,
    generate_workload_files, total_spec_bytes, transport::read_vm_hwm_kib,
};

#[derive(Debug, Default)]
struct NoopEventSink;

impl EventSink for NoopEventSink {
    fn emit(&self, _event: CoreEvent) {}
}

fn to_transport_cc(cc: CongestionKind) -> CongestionControllerKind {
    match cc {
        CongestionKind::Cubic => CongestionControllerKind::Cubic,
        CongestionKind::Bbr => CongestionControllerKind::Bbr,
    }
}

fn build_loopback_iroh_config(data_dir: &Path, cfg: &Config) -> IrohConfig {
    let mut iroh_cfg = IrohConfig::lan_only(data_dir);
    iroh_cfg.mdns = MdnsMode::Off;
    iroh_cfg.loopback_only = true;
    iroh_cfg.tuned_quic_windows = cfg.tuned_windows;
    iroh_cfg.congestion_controller = to_transport_cc(cfg.cc);
    iroh_cfg
}

#[allow(clippy::too_many_arguments)]
async fn run_arc_body(
    run_index: usize,
    cfg: &Config,
    specs: &[WorkloadFileSpec],
    total_bytes: u64,
    src_dir: &Path,
    dst_dir: &Path,
    sender_engine: &ArcEngine<IrohTransport, IrohTransport, SystemClock, RealFs, NoopEventSink>,
    recv_engine: &ArcEngine<IrohTransport, IrohTransport, SystemClock, RealFs, NoopEventSink>,
) -> Result<RunTimings> {
    let send_paths = match cfg.workload {
        WorkloadKind::Large => {
            let first = specs
                .first()
                .ok_or_else(|| anyhow!("large workload missing spec"))?;
            vec![src_dir.join(&first.rel_path)]
        }
        WorkloadKind::Small | WorkloadKind::Mixed => vec![src_dir.to_path_buf()],
    };

    let total_start = Instant::now();
    let import_start = Instant::now();
    let send_outcome = sender_engine
        .send(&send_paths, None, None, true)
        .await
        .map_err(|err| anyhow!("arc send failed: {err}"))?;
    let import_hash_secs = import_start.elapsed().as_secs_f64();

    let ticket = send_outcome
        .ticket
        .ok_or_else(|| anyhow!("arc send returned no ticket"))?;

    let transfer_start = Instant::now();
    let get_outcome = recv_engine
        .get_by_ticket(&ticket, dst_dir)
        .await
        .map_err(|err| anyhow!("arc get_by_ticket failed: {err}"))?;
    let transfer_secs = transfer_start.elapsed().as_secs_f64();
    let total_wall_secs = total_start.elapsed().as_secs_f64();

    let expected_files = u64::try_from(specs.len()).unwrap_or(u64::MAX);
    if get_outcome.files_received != expected_files {
        bail!(
            "arc received file count mismatch: expected {expected_files}, got {}",
            get_outcome.files_received
        );
    }
    if get_outcome.bytes_received != total_bytes {
        bail!(
            "arc received byte count mismatch: expected {total_bytes}, got {}",
            get_outcome.bytes_received
        );
    }

    let vm_hwm_kib = read_vm_hwm_kib();
    Ok(RunTimings {
        run_index,
        files: specs.len(),
        bytes: total_bytes,
        import_hash_secs,
        transfer_secs,
        export_secs: 0.0,
        total_wall_secs,
        vm_hwm_kib,
    })
}

pub(super) async fn run_arc_once(
    run_index: usize,
    cfg: &Config,
    specs: &[WorkloadFileSpec],
) -> Result<RunMetrics> {
    let total_bytes = total_spec_bytes(specs)?;
    let temp_dir = TempDir::new().context("create arc-stack temp dir")?;
    let src_dir = temp_dir.path().join("src");
    let dst_dir = temp_dir.path().join("dst");
    let sender_data = temp_dir.path().join("sender-data");
    let recv_data = temp_dir.path().join("recv-data");

    fs::create_dir_all(&src_dir).context("create src_dir")?;
    fs::create_dir_all(&dst_dir).context("create dst_dir")?;
    fs::create_dir_all(&sender_data).context("create sender_data")?;
    fs::create_dir_all(&recv_data).context("create recv_data")?;

    let run_seed = u64::try_from(run_index).unwrap_or(0).saturating_add(1);
    let src_dir_gen = src_dir.clone();
    let specs_gen = specs.to_vec();
    tokio::task::spawn_blocking(move || {
        generate_workload_files(&src_dir_gen, &specs_gen, run_seed)
    })
    .await
    .context("workload generation task join")??;

    let sender_store = Arc::new(
        ArcStore::open(sender_data.join("arc.redb"))
            .map_err(|err| anyhow!("open sender ArcStore: {err}"))?,
    );
    let recv_store = Arc::new(
        ArcStore::open(recv_data.join("arc.redb"))
            .map_err(|err| anyhow!("open recv ArcStore: {err}"))?,
    );

    let sender_transport = IrohTransport::bind_with_store(
        build_loopback_iroh_config(&sender_data, cfg),
        Arc::clone(&sender_store),
    )
    .await
    .map_err(|err| anyhow!("bind sender IrohTransport: {err}"))?;

    let recv_transport = match IrohTransport::bind_with_store(
        build_loopback_iroh_config(&recv_data, cfg),
        Arc::clone(&recv_store),
    )
    .await
    {
        Ok(t) => t,
        Err(err) => {
            let _ = sender_transport.shutdown().await;
            return Err(anyhow!("bind recv IrohTransport: {err}"));
        }
    };

    recv_transport.add_peer_addr(sender_transport.endpoint_addr());

    let sender_engine = ArcEngine::new(
        sender_transport.clone(),
        sender_transport.clone(),
        SystemClock,
        RealFs,
        NoopEventSink,
    )
    .with_store(sender_store);
    let recv_engine = ArcEngine::new(
        recv_transport.clone(),
        recv_transport.clone(),
        SystemClock,
        RealFs,
        NoopEventSink,
    )
    .with_store(recv_store);

    let body_res = run_arc_body(
        run_index,
        cfg,
        specs,
        total_bytes,
        &src_dir,
        &dst_dir,
        &sender_engine,
        &recv_engine,
    )
    .await;

    let recv_shut = recv_transport
        .shutdown()
        .await
        .map_err(|err| anyhow!("recv IrohTransport shutdown: {err}"));
    let sender_shut = sender_transport
        .shutdown()
        .await
        .map_err(|err| anyhow!("sender IrohTransport shutdown: {err}"));

    let timings = body_res?;
    recv_shut?;
    sender_shut?;

    Ok(RunMetrics::from_timings(timings))
}
