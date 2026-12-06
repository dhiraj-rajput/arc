//! `iroh` 1.x + `iroh-blobs` + mDNS transport and data-plane adapter for `arc-core`.

mod config;
mod control;
mod doctor;
mod error;
mod helpers;
pub mod path_telemetry;
mod plane;
mod trait_impls;
mod upload;

use std::fs;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use arc_core::{
    BoxFuture, CoreError, DataPlane, EndpointId, FetchResult, PreparedShare, ProbeCheck,
    ProgressFn, Transport, UploadReport,
};
use arc_proto::{OfferReplyKind, OfferSummary, Ticket, WireMessage};
use arc_safety::ScannedFile;
use arc_storage::ArcStore;
use iroh::{
    Endpoint, EndpointAddr, RelayMap, RelayMode, RelayUrl,
    address_lookup::memory::MemoryLookup,
    endpoint::{QuicTransportConfig, VarInt, presets},
    protocol::Router,
};
use iroh_blobs::{BlobsProtocol, api::downloader::Downloader, store::fs::FsStore};
use iroh_mdns_address_lookup::MdnsAddressLookup;
use noq_proto::congestion::{Bbr3Config, CubicConfig};
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc};
use tracing::{info, warn};

use crate::control::{ArcControlHandler, send_wire_over_endpoint};
use crate::doctor::{DoctorSettings, MdnsState, run_doctor_probe};
pub use crate::error::TransportError;
pub use crate::path_telemetry::{
    InterfaceSummary, PathInfoSnapshot, PathTelemetry, RouteKind, RouteTransition,
    classify_interface_addrs, path_info_from_connection, path_telemetry, telemetry_from_connection,
};
use crate::path_telemetry::{TelemetryCache, record_endpoint_telemetry};
pub use crate::plane::MAX_CONCURRENT_SMALL_IMPORTS;
use crate::plane::{FetchContext, fetch_by_ticket_blobs, fetch_offer_blobs, send_file_blobs};

pub use crate::config::{
    CongestionControllerKind, DEFAULT_CONNECT_TIMEOUT, IrohConfig, MdnsMode, NetworkMode,
    SEND_WND_64_MIB, STREAM_RWND_32_MIB,
};
use crate::helpers::{
    apply_custom_relays, apply_fixed_port, attach_mdns_lookup, build_quic_transport_config,
    download_pool_options, log_platform_datapath,
};

#[derive(Debug)]
struct IrohTransportInner {
    endpoint: Endpoint,
    endpoint_id: EndpointId,
    router: AsyncMutex<Option<Router>>,
    sender_store: FsStore,
    recv_store: FsStore,
    downloader: Downloader,
    memory_lookup: MemoryLookup,
    mdns_state: MdnsState,
    mode: NetworkMode,
    relay_urls: Vec<String>,
    relay_token_set: bool,
    public_relay_fallback: bool,
    port: Option<u16>,
    store: Mutex<Option<Arc<ArcStore>>>,
    peer_telemetry: Arc<TelemetryCache>,
    wire_rx: Mutex<Option<mpsc::UnboundedReceiver<(EndpointId, WireMessage)>>>,
    uploads: broadcast::Sender<UploadReport>,
    shut_down: AtomicBool,
}

/// Concrete [`arc_core::Transport`] and [`arc_core::DataPlane`] backed by `iroh`,
/// `iroh-blobs`, and `iroh-mdns-address-lookup`.
#[derive(Debug, Clone)]
pub struct IrohTransport {
    inner: Arc<IrohTransportInner>,
}

impl IrohTransport {
    /// Binds an `iroh` endpoint, `FsStore` send/receive stores, mDNS lookup, and `Router`
    /// accepting both `iroh_blobs::ALPN` and `arc_proto::ALPN`.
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
        let (wire_tx, wire_rx) = mpsc::unbounded_channel();
        let (upload_events, uploads) = crate::upload::watch_uploads();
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
                relay_urls: config.relay_urls,
                relay_token_set: config.relay_token.is_some(),
                public_relay_fallback: config.public_relay_fallback,
                port: config.port,
                store: Mutex::new(None),
                peer_telemetry,
                wire_rx: Mutex::new(Some(wire_rx)),
                uploads,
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

    /// Sends a raw `arc/1` [`WireMessage`] directly to `peer` (e.g., `PairInit` / `PairResponse` / `PairConfirm`).
    pub async fn send_wire_direct(
        &self,
        peer: EndpointId,
        message: WireMessage,
    ) -> Result<(), TransportError> {
        if self.inner.shut_down.load(Ordering::SeqCst) {
            return Err(TransportError::Endpoint(
                "transport is shut down".to_owned(),
            ));
        }
        send_wire_over_endpoint(
            &self.inner.endpoint,
            peer,
            message,
            &self.inner.peer_telemetry,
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

    /// Subscribes to live peer route transitions (`RouteTransition`, including relay → direct upgrades).
    #[must_use]
    pub fn subscribe_route_changes(&self) -> broadcast::Receiver<RouteTransition> {
        self.inner.peer_telemetry.subscribe()
    }

    /// Subscribes to reports of what peers download from this node.
    #[must_use]
    pub fn subscribe_uploads(&self) -> broadcast::Receiver<UploadReport> {
        self.inner.uploads.subscribe()
    }

    /// Returns cached route/RTT telemetry for `peer` observed on recent connections.
    #[must_use]
    pub fn cached_peer_telemetry(&self, peer: EndpointId) -> Option<PathTelemetry> {
        path_telemetry::cached_telemetry(&self.inner.peer_telemetry, peer)
    }

    /// Returns cached [`PathInfoSnapshot`] for `peer`, if already observed.
    #[must_use]
    pub fn peer_path_info(&self, peer: EndpointId) -> Option<PathInfoSnapshot> {
        self.cached_peer_telemetry(peer).map(|tel| {
            let route = RouteKind::from_label(&tel.route);
            PathInfoSnapshot {
                route,
                route_label: tel.route,
                rtt_ms: tel.rtt_ms,
                selected_addr: None,
            }
        })
    }

    /// Queries `endpoint.remote_info` for `peer`, merges any cached RTT, and returns [`PathTelemetry`].
    pub async fn peer_path_telemetry(&self, peer: EndpointId) -> Option<PathTelemetry> {
        let cached = self.cached_peer_telemetry(peer);
        let Ok(peer_id) = iroh::EndpointId::from_bytes(&peer) else {
            return cached;
        };
        if let Some(tel) = path_telemetry(&self.inner.endpoint, peer_id).await {
            record_endpoint_telemetry(&self.inner.peer_telemetry, peer, tel);
            return self.cached_peer_telemetry(peer);
        }
        cached
    }

    /// Explicitly probes `peer` over `arc/1` within `timeout` and returns the selected [`PathInfoSnapshot`].
    pub async fn probe_peer_path(
        &self,
        peer: EndpointId,
        timeout: Duration,
    ) -> Result<PathInfoSnapshot, TransportError> {
        let peer_id = iroh::EndpointId::from_bytes(&peer)
            .map_err(|e| TransportError::Endpoint(format!("invalid peer endpoint id: {e}")))?;
        let conn = tokio::time::timeout(
            timeout,
            self.inner.endpoint.connect(peer_id, arc_proto::ALPN),
        )
        .await
        .map_err(|_| TransportError::Endpoint("timed out probing peer path".to_owned()))?
        .map_err(|e| TransportError::Endpoint(format!("peer path probe connect failed: {e}")))?;

        let snapshot = path_info_from_connection(&conn).unwrap_or(PathInfoSnapshot {
            route: RouteKind::DirectInternet,
            route_label: "direct · internet".to_owned(),
            rtt_ms: None,
            selected_addr: None,
        });
        record_endpoint_telemetry(
            &self.inner.peer_telemetry,
            peer,
            PathTelemetry {
                route: snapshot.route_label.clone(),
                rtt_ms: snapshot.rtt_ms,
            },
        );
        conn.close(0u32.into(), b"probe");
        Ok(snapshot)
    }

    /// Runs `doctor` diagnostics, optionally including a factual path check for `test_peer`.
    pub async fn doctor_probe_with_peer(&self, test_peer: Option<EndpointId>) -> Vec<ProbeCheck> {
        run_doctor_probe(
            &self.inner.endpoint,
            &self.inner.mdns_state,
            &DoctorSettings {
                mode: self.inner.mode,
                configured_relays: &self.inner.relay_urls,
                relay_token_set: self.inner.relay_token_set,
                public_relay_fallback: self.inner.public_relay_fallback,
                port: self.inner.port,
            },
            test_peer,
        )
        .await
    }

    /// Takes the receiver channel for incoming `arc/1` [`WireMessage`] frames.
    ///
    /// Returns `None` if already taken.
    #[must_use]
    pub fn take_wire_receiver(&self) -> Option<mpsc::UnboundedReceiver<(EndpointId, WireMessage)>> {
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
