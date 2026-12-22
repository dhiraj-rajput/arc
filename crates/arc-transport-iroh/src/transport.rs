//! Core [`IrohTransport`] lifecycle: endpoint binding, peer addressing, wire control, and shutdown.

use std::collections::HashSet;
use std::fs;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_core::{EndpointId, UploadReport};
use arc_proto::WireMessage;
use arc_storage::ArcStore;
use iroh::{
    Endpoint, EndpointAddr, RelayUrl, address_lookup::memory::MemoryLookup, endpoint::presets,
    protocol::Router,
};
use iroh_blobs::{BlobsProtocol, api::downloader::Downloader, store::fs::FsStore};
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc};

use crate::approval::{ApprovalRegistry, PendingApproval};
use crate::config::{IrohConfig, MdnsMode, NetworkMode};
use crate::control::{ArcControlHandler, WIRE_CHANNEL_CAPACITY, send_wire_over_endpoint};
use crate::doctor::MdnsState;
use crate::error::TransportError;
use crate::helpers::{
    apply_custom_relays, apply_fixed_port, attach_mdns_lookup, build_quic_transport_config,
    download_pool_options, log_platform_datapath,
};
use crate::plane::{FetchContext, fetch_collection_manifest_blobs};
use crate::telemetry::TelemetryCache;
use crate::throttle::BandwidthLimiter;

#[derive(Debug)]
pub(crate) struct IrohTransportInner {
    pub(crate) endpoint: Endpoint,
    pub(crate) endpoint_id: EndpointId,
    pub(crate) router: AsyncMutex<Option<Router>>,
    pub(crate) sender_store: FsStore,
    pub(crate) recv_store: FsStore,
    pub(crate) downloader: Downloader,
    pub(crate) memory_lookup: MemoryLookup,
    pub(crate) mdns_state: MdnsState,
    pub(crate) mode: NetworkMode,
    pub(crate) connect_timeout: Duration,
    pub(crate) relay_urls: Vec<String>,
    pub(crate) relay_token_set: bool,
    pub(crate) public_relay_fallback: bool,
    pub(crate) port: Option<u16>,
    pub(crate) store: Mutex<Option<Arc<ArcStore>>>,
    pub(crate) peer_telemetry: Arc<TelemetryCache>,
    pub(crate) wire_rx: Mutex<Option<mpsc::Receiver<(EndpointId, WireMessage)>>>,
    pub(crate) uploads: broadcast::Sender<UploadReport>,
    pub(crate) revoked_hashes: Arc<Mutex<HashSet<[u8; 32]>>>,
    pub(crate) approvals: Arc<ApprovalRegistry>,
    pub(crate) download_limiter: Arc<BandwidthLimiter>,
    pub(crate) upload_limiter: Arc<BandwidthLimiter>,
    pub(crate) shut_down: AtomicBool,
}

/// Concrete [`arc_core::Transport`] and [`arc_core::DataPlane`] backed by `iroh`,
/// `iroh-blobs`, and `iroh-mdns-address-lookup`.
#[derive(Debug, Clone)]
pub struct IrohTransport {
    pub(crate) inner: Arc<IrohTransportInner>,
}

impl IrohTransport {
    /// Binds an `iroh` endpoint, `FsStore` send/receive stores, mDNS lookup, and `Router`
    /// accepting both `iroh_blobs::ALPN` and `arc_proto::ALPN`.
    #[allow(clippy::too_many_lines)]
    pub async fn bind(config: IrohConfig) -> Result<Self, TransportError> {
        let send_store_dir = config.data_dir.join("blobs-send");
        let recv_store_dir = config.data_dir.join("blobs-recv");
        fs::create_dir_all(&send_store_dir)?;
        fs::create_dir_all(&recv_store_dir)?;

        let sender_store = FsStore::load(&send_store_dir)
            .await
            .map_err(|e| TransportError::Blobs(format!("failed to load sender FsStore: {e}")))?;
        let recv_store = FsStore::load(&recv_store_dir)
            .await
            .map_err(|e| TransportError::Blobs(format!("failed to load recv FsStore: {e}")))?;

        let quic_cfg = build_quic_transport_config(&config);
        let memory_lookup = MemoryLookup::new();

        let token = config.relay_token.as_deref();
        let mut builder = match config.mode {
            NetworkMode::LanOnly => Endpoint::builder(presets::Minimal),
            NetworkMode::Hybrid => {
                let b = Endpoint::builder(presets::N0);
                apply_custom_relays(b, &config.relay_urls, token, config.public_relay_fallback)?
            }
            NetworkMode::ForceRelay => {
                let b = Endpoint::builder(presets::N0).clear_ip_transports();
                apply_custom_relays(b, &config.relay_urls, token, config.public_relay_fallback)?
            }
        }
        .address_lookup(memory_lookup.clone())
        .transport_config(quic_cfg);

        if let Some(sk) = config.secret_key {
            builder = builder.secret_key(iroh::SecretKey::from_bytes(&sk));
        }

        if let Some(port) = config.port
            && config.mode != NetworkMode::ForceRelay
            && !config.loopback_only
        {
            builder = apply_fixed_port(builder, port)?;
        }

        if config.loopback_only && config.mode != NetworkMode::ForceRelay {
            builder = builder
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")
                .map_err(|e| TransportError::Endpoint(format!("invalid loopback addr: {e}")))?;
        }

        let endpoint = builder
            .bind()
            .await
            .map_err(|e| TransportError::Endpoint(format!("failed to bind iroh endpoint: {e}")))?;

        let effective_mdns = if config.mode == NetworkMode::ForceRelay {
            MdnsMode::Off
        } else {
            config.mdns
        };
        let mdns_state = attach_mdns_lookup(&endpoint, effective_mdns);

        let peer_telemetry = Arc::new(TelemetryCache::new());
        let (wire_tx, wire_rx) = mpsc::channel(WIRE_CHANNEL_CAPACITY);
        let revoked_hashes = Arc::new(Mutex::new(HashSet::new()));
        let approvals = Arc::new(ApprovalRegistry::default());
        let download_limiter = Arc::new(BandwidthLimiter::default());
        let upload_limiter = Arc::new(BandwidthLimiter::default());
        let (upload_events, uploads) = crate::upload::watch_uploads(
            Arc::clone(&revoked_hashes),
            Arc::clone(&approvals),
            Arc::clone(&upload_limiter),
        );
        let blobs_protocol = BlobsProtocol::new(&sender_store, Some(upload_events));
        let control_handler =
            ArcControlHandler::new(wire_tx, Arc::clone(&peer_telemetry), memory_lookup.clone());

        let router = Router::builder(endpoint.clone())
            .accept(iroh_blobs::ALPN, blobs_protocol)
            .accept(arc_proto::ALPN, control_handler)
            .spawn();

        let downloader = Downloader::builder(&recv_store, &endpoint)
            .pool_options(download_pool_options(config.connect_timeout))
            .build();
        let endpoint_id = *endpoint.id().as_bytes();

        log_platform_datapath(config.mode, config.congestion_controller, &endpoint);

        Ok(Self {
            inner: Arc::new(IrohTransportInner {
                endpoint,
                endpoint_id,
                router: AsyncMutex::new(Some(router)),
                sender_store,
                recv_store,
                downloader,
                memory_lookup,
                mdns_state,
                mode: config.mode,
                connect_timeout: config.connect_timeout,
                relay_urls: config.relay_urls,
                relay_token_set: config.relay_token.is_some(),
                public_relay_fallback: config.public_relay_fallback,
                port: config.port,
                store: Mutex::new(None),
                peer_telemetry,
                wire_rx: Mutex::new(Some(wire_rx)),
                uploads,
                revoked_hashes,
                approvals,
                download_limiter,
                upload_limiter,
                shut_down: AtomicBool::new(false),
            }),
        })
    }

    /// Binds [`IrohTransport`] and attaches `store` for hash caching and `D18` local dedup.
    pub async fn bind_with_store(
        config: IrohConfig,
        store: Arc<ArcStore>,
    ) -> Result<Self, TransportError> {
        let transport = Self::bind(config).await?;
        Ok(transport.with_store(store))
    }

    /// Attaches an [`ArcStore`] for sender hash caching (`B11`–`B13`) and local dedup (`D17`–`D18`).
    #[must_use]
    pub fn with_store(self, store: Arc<ArcStore>) -> Self {
        let mut guard = self
            .inner
            .store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(store);
        drop(guard);
        self
    }

    /// Returns the attached [`ArcStore`], if any.
    #[must_use]
    pub fn store(&self) -> Option<Arc<ArcStore>> {
        self.inner
            .store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Returns a reference to the underlying `iroh::Endpoint`.
    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.inner.endpoint
    }

    /// Returns the local `iroh::EndpointAddr` (endpoint ID + bound IP/relay addresses).
    #[must_use]
    pub fn endpoint_addr(&self) -> EndpointAddr {
        self.inner.endpoint.addr()
    }

    /// Returns the [`MemoryLookup`] instance attached to this endpoint for out-of-band addressing.
    #[must_use]
    pub fn memory_lookup(&self) -> &MemoryLookup {
        &self.inner.memory_lookup
    }

    /// Injects a peer [`EndpointAddr`] into this endpoint's [`MemoryLookup`].
    pub fn add_peer_addr(&self, addr: EndpointAddr) {
        self.inner.memory_lookup.add_endpoint_info(addr);
    }

    /// Returns locally bound IP socket addresses (`SocketAddr`) for pairing URIs and out-of-band hints.
    #[must_use]
    pub fn local_socket_addrs(&self) -> Vec<std::net::SocketAddr> {
        self.inner.endpoint.addr().ip_addrs().copied().collect()
    }

    /// Registers a peer's known socket addresses into this endpoint's [`MemoryLookup`].
    pub fn register_peer_addrs(
        &self,
        peer: EndpointId,
        addrs: Vec<std::net::SocketAddr>,
    ) -> Result<(), TransportError> {
        let ep_id = iroh::EndpointId::from_bytes(&peer)
            .map_err(|e| TransportError::Endpoint(format!("invalid peer endpoint id: {e}")))?;
        let ep_addr =
            EndpointAddr::from_parts(ep_id, addrs.into_iter().map(iroh::TransportAddr::Ip));
        self.inner.memory_lookup.add_endpoint_info(ep_addr);
        Ok(())
    }

    /// Seeds configured custom relay URL(s) into [`MemoryLookup`] for `peer` so peers sharing
    /// a self-hosted relay can dial each other even without public pkarr DNS resolution.
    pub(crate) fn hint_configured_relays_for_peer(&self, peer: EndpointId) {
        if self.inner.mode == NetworkMode::LanOnly || self.inner.relay_urls.is_empty() {
            return;
        }
        let Ok(ep_id) = iroh::EndpointId::from_bytes(&peer) else {
            return;
        };
        let addrs: Vec<iroh::TransportAddr> = self
            .inner
            .relay_urls
            .iter()
            .filter_map(|raw| RelayUrl::from_str(raw.trim()).ok())
            .map(iroh::TransportAddr::Relay)
            .collect();
        if !addrs.is_empty() {
            self.inner
                .memory_lookup
                .add_endpoint_info(EndpointAddr::from_parts(ep_id, addrs));
        }
    }

    /// Sends a raw `arc/1` [`WireMessage`] directly to `peer` (e.g., `PairInit` / `PairResponse` / `PairConfirm`).
    pub async fn send_wire_direct(
        &self,
        peer: EndpointId,
        message: WireMessage,
    ) -> Result<(), TransportError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(TransportError::Shutdown);
        }
        self.hint_configured_relays_for_peer(peer);
        send_wire_over_endpoint(
            &self.inner.endpoint,
            peer,
            message,
            &self.inner.peer_telemetry,
            self.inner.connect_timeout,
            self.is_lan_only(),
        )
        .await
    }

    /// Returns the active [`NetworkMode`] (`LanOnly`, `Hybrid`, or `ForceRelay`).
    #[must_use]
    pub fn network_mode(&self) -> NetworkMode {
        self.inner.mode
    }

    /// Returns `true` if this transport was initialized in `--lan-only` mode.
    #[must_use]
    pub fn is_lan_only(&self) -> bool {
        self.inner.mode == NetworkMode::LanOnly
    }

    /// Returns `true` if this transport was initialized in `--force-relay` mode (`E21`).
    #[must_use]
    pub fn is_force_relay(&self) -> bool {
        self.inner.mode == NetworkMode::ForceRelay
    }

    /// Returns custom configured relay URLs, if any.
    #[must_use]
    pub fn relay_urls(&self) -> &[String] {
        &self.inner.relay_urls
    }

    /// Sets the global download rate cap in bytes/sec (`0` = unlimited).
    pub fn set_download_limit_bps(&self, limit_bps: u64) {
        self.inner.download_limiter.set_limit_bps(limit_bps);
    }

    /// Returns the currently configured global download rate cap in bytes/sec (`0` = unlimited).
    #[must_use]
    pub fn download_limit_bps(&self) -> u64 {
        self.inner.download_limiter.limit_bps()
    }

    /// Sets the global upload rate cap in bytes/sec (`0` = unlimited).
    pub fn set_upload_limit_bps(&self, limit_bps: u64) {
        self.inner.upload_limiter.set_limit_bps(limit_bps);
    }

    /// Returns the currently configured global upload rate cap in bytes/sec (`0` = unlimited).
    #[must_use]
    pub fn upload_limit_bps(&self) -> u64 {
        self.inner.upload_limiter.limit_bps()
    }

    /// Marks `root_hash` as requiring explicit sender authorization (`--approve`) before download.
    pub fn require_approval(&self, root_hash: [u8; 32]) {
        self.inner.approvals.require(root_hash);
    }

    /// Lists shares currently awaiting sender approval (`--approve`).
    #[must_use]
    pub fn pending_approvals(&self) -> Vec<PendingApproval> {
        self.inner.approvals.list_pending()
    }

    /// Resolves a gated share by transfer ID prefix or full 64-hex root hash (`allow = true|false`).
    #[must_use]
    pub fn respond_approval(&self, id_hex: &str, allow: bool) -> Option<[u8; 32]> {
        self.inner.approvals.respond_by_id(id_hex, allow)
    }

    /// Fetches only the collection `HashSeq` and metadata blob from `from` (zero payload bytes)
    /// for pre-download browsable folder manifests (`offers.manifest`).
    pub async fn fetch_collection_manifest(
        &self,
        from: EndpointId,
        root_hash: [u8; 32],
    ) -> Result<Vec<String>, TransportError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(TransportError::Shutdown);
        }
        self.hint_configured_relays_for_peer(from);
        let store = self.store();
        let noop = |_bytes: u64| {};
        let ctx = FetchContext {
            endpoint: &self.inner.endpoint,
            recv_store: &self.inner.recv_store,
            downloader: &self.inner.downloader,
            history_store: store.as_deref(),
            telemetry: &self.inner.peer_telemetry,
            download_limiter: &self.inner.download_limiter,
            download_limit_override_bps: None,
            progress: &noop,
        };
        fetch_collection_manifest_blobs(&ctx, from, root_hash).await
    }

    /// Takes the bounded receiver channel for incoming `arc/1` [`WireMessage`] frames.
    ///
    /// Returns `None` if already taken.
    #[must_use]
    pub fn take_wire_receiver(&self) -> Option<mpsc::Receiver<(EndpointId, WireMessage)>> {
        self.inner
            .wire_rx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// Returns the hex-encoded 32-byte endpoint ID.
    #[must_use]
    pub fn endpoint_id_hex(&self) -> String {
        arc_core::encode_hex(&self.inner.endpoint_id)
    }

    /// Gracefully shuts down the downloader, router, endpoint, and `recv_store`.
    ///
    /// Avoids double-shutting down `sender_store`, because `Router::shutdown()` already invokes
    /// `BlobsProtocol::shutdown()`, which closes `sender_store`.
    pub async fn shutdown(&self) -> Result<(), TransportError> {
        if self.inner.shut_down.swap(true, Ordering::SeqCst) {
            return Ok(());
        }

        let _ = self.inner.downloader.wait_idle().await;

        let maybe_router = self.inner.router.lock().await.take();
        if let Some(router) = maybe_router {
            router
                .shutdown()
                .await
                .map_err(|e| TransportError::Endpoint(format!("router shutdown failed: {e}")))?;
        }

        self.inner
            .recv_store
            .shutdown()
            .await
            .map_err(|e| TransportError::Blobs(format!("recv store shutdown failed: {e}")))?;

        Ok(())
    }
}
