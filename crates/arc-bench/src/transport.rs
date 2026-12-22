//! Loopback `iroh` transport pair setup, blob download trigger, and Linux `VmHWM` reading.

use std::{fs, sync::Arc};

use anyhow::{Result, anyhow};
use iroh::{
    Endpoint, EndpointId,
    address_lookup::memory::MemoryLookup,
    endpoint::{QuicTransportConfig, VarInt, presets},
    protocol::Router,
};
use iroh_blobs::{
    BlobsProtocol, Hash, HashAndFormat,
    api::downloader::{Downloader, Shuffled},
    store::fs::FsStore,
};
use noq_proto::congestion::{Bbr3Config, CubicConfig};

use super::{CongestionKind, SEND_WND_64_MIB, STREAM_RWND_32_MIB, WorkloadKind};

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
    let recv_ep = match Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .map_err(|err| anyhow!("recv bind_addr: {err:?}"))?
        .address_lookup(lookup)
        .transport_config(transport_cfg)
        .bind()
        .await
    {
        Ok(ep) => ep,
        Err(err) => {
            let _ = router.shutdown().await;
            return Err(anyhow!("bind recv endpoint: {err:?}"));
        }
    };

    Ok((router, recv_ep))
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
