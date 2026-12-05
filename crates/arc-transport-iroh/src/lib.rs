//! `iroh` 1.x + `iroh-blobs` + mDNS transport and data-plane adapter for `arc-core`.

mod control;
mod doctor;
mod error;
pub mod path_telemetry;
mod plane;

use std::fs;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use arc_core::{
    BoxFuture, CoreError, DataPlane, EndpointId, FetchResult, PreparedShare, ProbeCheck, Transport,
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
use crate::doctor::{MdnsState, run_doctor_probe};
pub use crate::error::TransportError;
pub use crate::path_telemetry::{
    DEFAULT_MAX_MDNS_PEERS, InterfaceSummary, MdnsPeerCache, MdnsPeerEntry, PathInfoSnapshot,
    PathTelemetry, RouteKind, RouteTransition, classify_interface_addrs, path_info_from_connection,
    path_telemetry, telemetry_from_connection,
};
use crate::path_telemetry::{TelemetryCache, record_endpoint_telemetry};
pub use crate::plane::MAX_CONCURRENT_SMALL_IMPORTS;
use crate::plane::{FetchContext, fetch_by_ticket_blobs, fetch_offer_blobs, send_file_blobs};

/// Default QUIC per-stream receive window (`32 MiB`, ADR 0001 / ADR 0005).
pub const STREAM_RWND_32_MIB: u32 = 32 * 1024 * 1024;
/// Default QUIC connection send window (`64 MiB`, ADR 0001 / ADR 0005).
pub const SEND_WND_64_MIB: u64 = 64 * 1024 * 1024;
/// Default connection attempt timeout when dialing peers (`10s`, `E05` / `E20`).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// QUIC congestion control algorithm selection (ADR 0001 / ADR 0005).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CongestionControllerKind {
    /// CUBIC congestion control (`noq_proto::congestion::CubicConfig`, ADR 0005 default).
    #[default]
    Cubic,
    /// `BBRv3` congestion control (`noq_proto::congestion::Bbr3Config`).
    Bbr,
}

/// Transport reachability mode (`--lan-only`, hybrid internet/relay fallback, or `--force-relay`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkMode {
    /// Offline-first LAN/loopback mode (`presets::Minimal`, relays and DNS/pkarr disabled).
    LanOnly,
    /// Hybrid mode (`presets::N0`, mDNS + N0/custom relay/DNS/pkarr).
    Hybrid,
    /// Relay-only privacy mode (`presets::N0` + `clear_ip_transports()`, mDNS disabled, `E21`).
    ForceRelay,
}

/// mDNS LAN discovery behavior (§4.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdnsMode {
    /// Do not initialize mDNS lookup.
    Off,
    /// Listen for LAN peers without announcing this endpoint (`--advertise false`).
    ListenOnly,
    /// Listen and announce this endpoint on the LAN (`--advertise true`).
    Advertise,
}

/// Configuration for [`IrohTransport`].
#[derive(Debug, Clone)]
pub struct IrohConfig {
    /// Directory under which `blobs-send` and `blobs-recv` `FsStore` instances are persisted.
    pub data_dir: PathBuf,
    /// Network reachability mode (`LanOnly`, `Hybrid`, or `ForceRelay`).
    pub mode: NetworkMode,
    /// mDNS discovery and announcement mode.
    pub mdns: MdnsMode,
    /// Optional custom relay server URLs (`RelayMode::Custom`); empty uses default N0 relays.
    pub relay_urls: Vec<String>,
    /// Bounded cache size for conference-LAN mDNS discoveries (`E18`).
    pub max_mdns_peers: usize,
    /// Timeout used for explicit connect / path probes (`E05`, `E20`).
    pub connect_timeout: Duration,
    /// When `true`, binds only `127.0.0.1:0` (ignored in `ForceRelay`, useful for loopback tests).
    pub loopback_only: bool,
    /// When `true`, applies tuned stream receive and connection send QUIC windows.
    pub tuned_quic_windows: bool,
    /// QUIC congestion controller (`Cubic` default, `Bbr` optional).
    pub congestion_controller: CongestionControllerKind,
    /// QUIC stream receive window in bytes when `tuned_quic_windows` is enabled (`32 MiB` default).
    pub stream_receive_window: u32,
    /// QUIC connection send window in bytes when `tuned_quic_windows` is enabled (`64 MiB` default).
    pub send_window: u64,
    /// Optional 32-byte Ed25519 secret key binding a persistent `EndpointId` (e.g., per-device identity key).
    pub secret_key: Option<[u8; 32]>,
}

impl Default for IrohConfig {
    fn default() -> Self {
        Self::hybrid(".arc")
    }
}

impl IrohConfig {
    /// Creates an offline-first `--lan-only` configuration rooted at `data_dir`.
    #[must_use]
    pub fn lan_only(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            mode: NetworkMode::LanOnly,
            mdns: MdnsMode::Advertise,
            relay_urls: Vec::new(),
            max_mdns_peers: DEFAULT_MAX_MDNS_PEERS,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            loopback_only: false,
            tuned_quic_windows: true,
            congestion_controller: CongestionControllerKind::Cubic,
            stream_receive_window: STREAM_RWND_32_MIB,
            send_window: SEND_WND_64_MIB,
            secret_key: None,
        }
    }

    /// Creates a hybrid (mDNS + N0/custom relay/DNS) configuration rooted at `data_dir`.
    #[must_use]
    pub fn hybrid(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            mode: NetworkMode::Hybrid,
            mdns: MdnsMode::Advertise,
            relay_urls: Vec::new(),
            max_mdns_peers: DEFAULT_MAX_MDNS_PEERS,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            loopback_only: false,
            tuned_quic_windows: true,
            congestion_controller: CongestionControllerKind::Cubic,
            stream_receive_window: STREAM_RWND_32_MIB,
            send_window: SEND_WND_64_MIB,
            secret_key: None,
        }
    }

    /// Creates a relay-only `--force-relay` configuration rooted at `data_dir` (`E21`).
    #[must_use]
    pub fn force_relay(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            mode: NetworkMode::ForceRelay,
            mdns: MdnsMode::Off,
            relay_urls: Vec::new(),
            max_mdns_peers: DEFAULT_MAX_MDNS_PEERS,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            loopback_only: false,
            tuned_quic_windows: true,
            congestion_controller: CongestionControllerKind::Cubic,
            stream_receive_window: STREAM_RWND_32_MIB,
            send_window: SEND_WND_64_MIB,
            secret_key: None,
        }
    }

    /// Pins an explicit 32-byte Ed25519 secret key onto this `iroh` endpoint.
    #[must_use]
    pub const fn with_secret_key(mut self, secret_key: [u8; 32]) -> Self {
        self.secret_key = Some(secret_key);
        self
    }

    /// Attaches explicit custom relay URLs (`https://...` or `http://...`).
    #[must_use]
    pub fn with_relay_urls<I, S>(mut self, urls: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.relay_urls = urls
            .into_iter()
            .map(Into::into)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        self
    }
}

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
    mdns_cache: Mutex<MdnsPeerCache>,
    mode: NetworkMode,
    relay_urls: Vec<String>,
    connect_timeout: Duration,
    store: Mutex<Option<Arc<ArcStore>>>,
    peer_telemetry: Arc<TelemetryCache>,
    wire_rx: Mutex<Option<mpsc::UnboundedReceiver<(EndpointId, WireMessage)>>>,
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

        let mut builder = match config.mode {
            NetworkMode::LanOnly => Endpoint::builder(presets::Minimal),
            NetworkMode::Hybrid => {
                let b = Endpoint::builder(presets::N0);
                apply_custom_relays(b, &config.relay_urls)?
            }
            NetworkMode::ForceRelay => {
                let b = Endpoint::builder(presets::N0).clear_ip_transports();
                apply_custom_relays(b, &config.relay_urls)?
            }
        }
        .address_lookup(memory_lookup.clone())
        .transport_config(quic_cfg);

        if let Some(sk) = config.secret_key {
            builder = builder.secret_key(iroh::SecretKey::from_bytes(&sk));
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
        let blobs_protocol = BlobsProtocol::new(&sender_store, None);
        let control_handler =
            ArcControlHandler::new(wire_tx, Arc::clone(&peer_telemetry), memory_lookup.clone());

        let router = Router::builder(endpoint.clone())
            .accept(iroh_blobs::ALPN, blobs_protocol)
            .accept(arc_proto::ALPN, control_handler)
            .spawn();

        let downloader = Downloader::new(&recv_store, &endpoint);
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
                mdns_cache: Mutex::new(MdnsPeerCache::new(config.max_mdns_peers)),
                mode: config.mode,
                relay_urls: config.relay_urls,
                connect_timeout: config.connect_timeout,
                store: Mutex::new(None),
                peer_telemetry,
                wire_rx: Mutex::new(Some(wire_rx)),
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
        self.inner
            .endpoint
            .addr()
            .ip_addrs()
            .copied()
            .collect()
    }

    /// Registers a peer's known socket addresses into this endpoint's [`MemoryLookup`].
    pub fn register_peer_addrs(
        &self,
        peer: EndpointId,
        addrs: Vec<std::net::SocketAddr>,
    ) -> Result<(), TransportError> {
        let ep_id = iroh::EndpointId::from_bytes(&peer)
            .map_err(|e| TransportError::Endpoint(format!("invalid peer endpoint id: {e}")))?;
        let ep_addr = EndpointAddr::from_parts(
            ep_id,
            addrs.into_iter().map(iroh::TransportAddr::Ip),
        );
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
            return Err(TransportError::Endpoint("transport is shut down".to_owned()));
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

    /// Records a discovered LAN peer into the bounded conference-LAN mDNS cache (`E18`).
    pub fn record_mdns_peer(&self, peer: EndpointId, label: Option<String>, now_unix: u64) {
        let mut guard = self
            .inner
            .mdns_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.record(peer, label, now_unix);
    }

    /// Returns a bounded, newest-first page of discovered LAN peers (`E18`).
    #[must_use]
    pub fn list_mdns_peers(&self, offset: usize, limit: usize) -> Vec<MdnsPeerEntry> {
        let guard = self
            .inner
            .mdns_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.list_page(offset, limit)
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
            self.inner.mode,
            &self.inner.relay_urls,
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

impl Transport for IrohTransport {
    fn endpoint_id(&self) -> EndpointId {
        self.inner.endpoint_id
    }

    fn send_wire(
        &self,
        peer: EndpointId,
        message: WireMessage,
        lan_only: bool,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            if self.inner.shut_down.load(Ordering::SeqCst) {
                return Err(CoreError::Transport("transport is shut down".to_owned()));
            }
            if lan_only && self.inner.mode == NetworkMode::ForceRelay {
                return Err(CoreError::Transport(
                    "cannot satisfy --lan-only while transport is in --force-relay mode".to_owned(),
                ));
            }
            send_wire_over_endpoint(
                &self.inner.endpoint,
                peer,
                message,
                &self.inner.peer_telemetry,
            )
            .await
            .map_err(CoreError::from)
        })
    }

    fn accept_offer(
        &self,
        peer: EndpointId,
        offer_id: arc_core::OfferId,
        selection: Option<Vec<usize>>,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let msg = WireMessage::OfferReply {
                offer_id,
                kind: OfferReplyKind::Accept { selection },
            };
            self.send_wire(peer, msg, self.is_lan_only()).await
        })
    }

    fn doctor_probe(&self) -> BoxFuture<'_, Result<Vec<ProbeCheck>, CoreError>> {
        Box::pin(async move { Ok(self.doctor_probe_with_peer(None).await) })
    }
}

impl DataPlane for IrohTransport {
    fn send_file(
        &self,
        files: Vec<ScannedFile>,
        lan_only: bool,
    ) -> BoxFuture<'_, Result<PreparedShare, CoreError>> {
        Box::pin(async move {
            if self.inner.shut_down.load(Ordering::SeqCst) {
                return Err(CoreError::DataPlane("transport is shut down".to_owned()));
            }
            if lan_only && self.inner.mode == NetworkMode::ForceRelay {
                return Err(CoreError::Transport(
                    "cannot satisfy --lan-only while transport is in --force-relay mode".to_owned(),
                ));
            }
            let store = self.store();
            send_file_blobs(&self.inner.sender_store, store, files)
                .await
                .map_err(CoreError::from)
        })
    }

    fn fetch_by_ticket(
        &self,
        ticket: Ticket,
        out_dir: PathBuf,
    ) -> BoxFuture<'_, Result<FetchResult, CoreError>> {
        Box::pin(async move {
            if self.inner.shut_down.load(Ordering::SeqCst) {
                return Err(CoreError::DataPlane("transport is shut down".to_owned()));
            }
            let _ = self.inner.connect_timeout;
            let store = self.store();
            let ctx = FetchContext {
                endpoint: &self.inner.endpoint,
                recv_store: &self.inner.recv_store,
                downloader: &self.inner.downloader,
                history_store: store.as_deref(),
                telemetry: &self.inner.peer_telemetry,
            };
            fetch_by_ticket_blobs(&ctx, ticket, out_dir)
                .await
                .map_err(CoreError::from)
        })
    }

    fn fetch_offer(
        &self,
        peer: EndpointId,
        summary: OfferSummary,
        selection: Option<Vec<usize>>,
        out_dir: PathBuf,
    ) -> BoxFuture<'_, Result<FetchResult, CoreError>> {
        Box::pin(async move {
            if self.inner.shut_down.load(Ordering::SeqCst) {
                return Err(CoreError::DataPlane("transport is shut down".to_owned()));
            }
            let store = self.store();
            let ctx = FetchContext {
                endpoint: &self.inner.endpoint,
                recv_store: &self.inner.recv_store,
                downloader: &self.inner.downloader,
                history_store: store.as_deref(),
                telemetry: &self.inner.peer_telemetry,
            };
            fetch_offer_blobs(&ctx, peer, summary, selection, out_dir)
                .await
                .map_err(CoreError::from)
        })
    }
}

fn apply_custom_relays(
    builder: iroh::endpoint::Builder,
    relay_urls: &[String],
) -> Result<iroh::endpoint::Builder, TransportError> {
    if relay_urls.is_empty() {
        return Ok(builder);
    }
    let mut parsed = Vec::with_capacity(relay_urls.len());
    for raw in relay_urls {
        let url = RelayUrl::from_str(raw.trim()).map_err(|e| {
            TransportError::Endpoint(format!("invalid custom relay URL `{raw}`: {e}"))
        })?;
        parsed.push(url);
    }
    Ok(builder.relay_mode(RelayMode::Custom(RelayMap::from_iter(parsed))))
}

fn log_platform_datapath(mode: NetworkMode, cc: CongestionControllerKind, endpoint: &Endpoint) {
    let bound_count = endpoint.bound_sockets().len();
    #[cfg(target_os = "linux")]
    let platform_note = "linux GSO/GRO + recvmmsg";
    #[cfg(target_os = "windows")]
    let platform_note = "windows USO/URO";
    #[cfg(target_os = "macos")]
    let platform_note = "macos Apple datapath";
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    let platform_note = "generic UDP datapath";

    info!(
        id = %endpoint.id().fmt_short(),
        mode = ?mode,
        cc = ?cc,
        bound_sockets = bound_count,
        datapath = platform_note,
        "bound IrohTransport"
    );
}

fn build_quic_transport_config(config: &IrohConfig) -> QuicTransportConfig {
    let mut quic_builder = QuicTransportConfig::builder();
    quic_builder = match config.congestion_controller {
        CongestionControllerKind::Cubic => {
            quic_builder.congestion_controller_factory(Arc::new(CubicConfig::default()))
        }
        CongestionControllerKind::Bbr => {
            quic_builder.congestion_controller_factory(Arc::new(Bbr3Config::default()))
        }
    };
    if config.tuned_quic_windows {
        quic_builder = quic_builder
            .stream_receive_window(VarInt::from_u32(config.stream_receive_window))
            .send_window(config.send_window);
    }
    quic_builder.build()
}

fn attach_mdns_lookup(endpoint: &Endpoint, mdns: MdnsMode) -> MdnsState {
    match mdns {
        MdnsMode::Off => MdnsState::Disabled,
        MdnsMode::ListenOnly | MdnsMode::Advertise => {
            let advertise = mdns == MdnsMode::Advertise;
            match MdnsAddressLookup::builder()
                .advertise(advertise)
                .build(endpoint.id())
            {
                Ok(lookup) => match endpoint.address_lookup() {
                    Ok(lookup_set) => {
                        lookup_set.add(lookup);
                        MdnsState::Bound { advertise }
                    }
                    Err(e) => {
                        warn!(error = %e, "endpoint address_lookup unavailable for mDNS");
                        MdnsState::BindFailed(e.to_string())
                    }
                },
                Err(e) => {
                    warn!(error = %e, "mDNS address lookup bind failed; falling back to direct/memory lookup");
                    MdnsState::BindFailed(e.to_string())
                }
            }
        }
    }
}
