//! Route, RTT, interface classification, transition telemetry, and bounded mDNS cache over `iroh` 1.6.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;

use arc_core::EndpointId;
use iroh::endpoint::{Connection, TransportAddrUsage};
use iroh::{Endpoint, TransportAddr};
use tokio::sync::broadcast;

/// Default bounded capacity for discovered conference-LAN mDNS peers (`E18`).
pub const DEFAULT_MAX_MDNS_PEERS: usize = 256;
const ROUTE_EVENT_CHANNEL_CAP: usize = 128;

/// Normalized peer route category reported across telemetry and UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RouteKind {
    /// Direct UDP/QUIC path over a local/private LAN or loopback address.
    DirectLan,
    /// Direct UDP/QUIC path over a public internet address.
    DirectInternet,
    /// Traffic currently relayed through an iroh relay server.
    Relay,
}

impl RouteKind {
    /// Stable display label (`"direct · LAN"`, `"direct · internet"`, or `"relay"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DirectLan => "direct · LAN",
            Self::DirectInternet => "direct · internet",
            Self::Relay => "relay",
        }
    }

    /// Returns `true` for direct P2P paths (`DirectLan` or `DirectInternet`).
    #[must_use]
    pub const fn is_direct(self) -> bool {
        matches!(self, Self::DirectLan | Self::DirectInternet)
    }

    /// Parses a display route label back into [`RouteKind`].
    #[must_use]
    pub fn from_label(label: &str) -> Self {
        match label {
            "direct · LAN" => Self::DirectLan,
            "relay" => Self::Relay,
            _ => Self::DirectInternet,
        }
    }
}

/// Snapshot of a peer's selected transport path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathInfoSnapshot {
    /// Categorized route kind.
    pub route: RouteKind,
    /// Human-readable route label (`"direct · LAN"`, `"direct · internet"`, or `"relay"`).
    pub route_label: String,
    /// Smoothed QUIC round-trip time in milliseconds, when known.
    pub rtt_ms: Option<u32>,
    /// Selected remote socket/relay address string, when known.
    pub selected_addr: Option<String>,
}

/// Emitted whenever a peer switches transport route (e.g., `"relay"` upgraded to `"direct · LAN"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteTransition {
    /// Remote peer endpoint ID.
    pub peer: EndpointId,
    /// Previous route kind, if one had been observed earlier.
    pub from: Option<RouteKind>,
    /// New active route kind.
    pub to: RouteKind,
    /// Measured RTT in milliseconds on the new path, if known.
    pub rtt_ms: Option<u32>,
    /// `true` when the path upgraded from [`RouteKind::Relay`] to a direct path.
    pub upgraded: bool,
}

/// Observed transport route and optional round-trip time for an active or recent peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathTelemetry {
    /// Human-readable route label (`"direct · LAN"`, `"direct · internet"`, or `"relay"`).
    pub route: String,
    /// Measured QUIC path round-trip time in milliseconds, when known.
    pub rtt_ms: Option<u32>,
}

#[derive(Debug)]
pub(crate) struct TelemetryCache {
    entries: Mutex<HashMap<EndpointId, (RouteKind, PathTelemetry)>>,
    tx: broadcast::Sender<RouteTransition>,
}

impl Default for TelemetryCache {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetryCache {
    pub(crate) fn new() -> Self {
        let (tx, _rx) = broadcast::channel(ROUTE_EVENT_CHANNEL_CAP);
        Self {
            entries: Mutex::new(HashMap::new()),
            tx,
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<RouteTransition> {
        self.tx.subscribe()
    }
}

pub(crate) fn record_connection_telemetry(
    cache: &TelemetryCache,
    peer: EndpointId,
    conn: &Connection,
) {
    if let Some(telemetry) = telemetry_from_connection(conn) {
        record_endpoint_telemetry(cache, peer, telemetry);
    }
}

pub(crate) fn record_endpoint_telemetry(
    cache: &TelemetryCache,
    peer: EndpointId,
    telemetry: PathTelemetry,
) {
    let next_kind = RouteKind::from_label(&telemetry.route);
    let transition = {
        let mut guard = cache
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev_entry = guard.get(&peer).cloned();
        let merged_rtt = telemetry.rtt_ms.or_else(|| {
            prev_entry
                .as_ref()
                .filter(|(_, prev)| prev.route == telemetry.route)
                .and_then(|(_, prev)| prev.rtt_ms)
        });
        let updated = PathTelemetry {
            route: telemetry.route,
            rtt_ms: merged_rtt,
        };
        guard.insert(peer, (next_kind, updated));

        match prev_entry {
            Some((prev_kind, _)) if prev_kind != next_kind => Some(RouteTransition {
                peer,
                from: Some(prev_kind),
                to: next_kind,
                rtt_ms: merged_rtt,
                upgraded: prev_kind == RouteKind::Relay && next_kind.is_direct(),
            }),
            None => Some(RouteTransition {
                peer,
                from: None,
                to: next_kind,
                rtt_ms: merged_rtt,
                upgraded: false,
            }),
            Some(_) => None,
        }
    };

    if let Some(ev) = transition {
        let _ = cache.tx.send(ev);
    }
}

pub(crate) fn cached_telemetry(cache: &TelemetryCache, peer: EndpointId) -> Option<PathTelemetry> {
    let guard = cache
        .entries
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.get(&peer).map(|(_, t)| t.clone())
}

/// Extracts [`PathInfoSnapshot`] from an open `iroh` [`Connection`].
#[must_use]
pub fn path_info_from_connection(conn: &Connection) -> Option<PathInfoSnapshot> {
    let paths = conn.paths();
    let selected = paths
        .iter()
        .find(iroh::endpoint::Path::is_selected)
        .or_else(|| paths.iter().next())?;

    let route = classify_route_kind(selected.remote_addr());
    let rtt_ms = u32::try_from(selected.rtt().as_millis()).ok();
    let selected_addr = Some(match selected.remote_addr() {
        TransportAddr::Ip(sock) => sock.to_string(),
        TransportAddr::Relay(url) => url.to_string(),
        other => format!("{other:?}"),
    });
    Some(PathInfoSnapshot {
        route,
        route_label: route.as_str().to_owned(),
        rtt_ms,
        selected_addr,
    })
}

/// Extracts route classification and smoothed RTT from an open `iroh` [`Connection`].
#[must_use]
pub fn telemetry_from_connection(conn: &Connection) -> Option<PathTelemetry> {
    path_info_from_connection(conn).map(|info| PathTelemetry {
        route: info.route_label,
        rtt_ms: info.rtt_ms,
    })
}

/// Inspects `endpoint.remote_info(peer)` in `iroh` 1.6 and classifies the active path route.
pub async fn path_telemetry(endpoint: &Endpoint, peer: iroh::EndpointId) -> Option<PathTelemetry> {
    let info = endpoint.remote_info(peer).await?;
    let mut active_ip: Option<IpAddr> = None;
    let mut fallback_ip: Option<IpAddr> = None;
    let mut has_active_relay = false;
    let mut has_relay = false;

    for addr_info in info.addrs() {
        let is_active = matches!(addr_info.usage(), TransportAddrUsage::Active);
        match addr_info.addr() {
            TransportAddr::Ip(sock) => {
                if is_active {
                    active_ip.get_or_insert_with(|| sock.ip());
                } else {
                    fallback_ip.get_or_insert_with(|| sock.ip());
                }
            }
            TransportAddr::Relay(_) => {
                if is_active {
                    has_active_relay = true;
                } else {
                    has_relay = true;
                }
            }
            _ => {}
        }
    }

    let route = if let Some(ip) = active_ip {
        classify_ip(ip)
    } else if has_active_relay {
        "relay"
    } else if let Some(ip) = fallback_ip {
        classify_ip(ip)
    } else if has_relay {
        "relay"
    } else {
        return None;
    };

    Some(PathTelemetry {
        route: route.to_owned(),
        rtt_ms: None,
    })
}

/// Entry stored in [`MdnsPeerCache`] for bounded conference-LAN discovery (`E18`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdnsPeerEntry {
    /// Discovered peer endpoint ID.
    pub endpoint_id: EndpointId,
    /// Optional human-readable label observed locally.
    pub label: Option<String>,
    /// Unix timestamp (seconds) when last seen.
    pub last_seen_unix: u64,
}

/// Bounded FIFO/LRU cache capping mDNS conference discovery state (`E18`).
#[derive(Debug, Clone)]
pub struct MdnsPeerCache {
    cap: usize,
    entries: VecDeque<MdnsPeerEntry>,
    total_evicted: u64,
}

impl Default for MdnsPeerCache {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_MDNS_PEERS)
    }
}

impl MdnsPeerCache {
    /// Creates an [`MdnsPeerCache`] holding at most `cap.max(1)` entries.
    #[must_use]
    pub fn new(cap: usize) -> Self {
        let effective = cap.max(1);
        Self {
            cap: effective,
            entries: VecDeque::with_capacity(effective),
            total_evicted: 0,
        }
    }

    /// Returns the configured maximum number of retained peers.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.cap
    }

    /// Returns the current number of cached peers (`<= capacity()`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no peers are cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Total number of older entries evicted when overflowing `capacity()`.
    #[must_use]
    pub const fn total_evicted(&self) -> u64 {
        self.total_evicted
    }

    /// Inserts or refreshes a discovered mDNS peer, evicting the oldest entry if full.
    pub fn record(&mut self, endpoint_id: EndpointId, label: Option<String>, now_unix: u64) {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|entry| entry.endpoint_id == endpoint_id)
        {
            self.entries.remove(pos);
        } else if self.entries.len() >= self.cap && self.entries.pop_front().is_some() {
            self.total_evicted = self.total_evicted.saturating_add(1);
        }
        self.entries.push_back(MdnsPeerEntry {
            endpoint_id,
            label,
            last_seen_unix: now_unix,
        });
    }

    /// Returns a bounded page of discovered peers (newest-first).
    #[must_use]
    pub fn list_page(&self, offset: usize, limit: usize) -> Vec<MdnsPeerEntry> {
        if limit == 0 {
            return Vec::new();
        }
        self.entries
            .iter()
            .rev()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect()
    }
}

/// Factual interface address classification (`E11`, `E19`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InterfaceSummary {
    /// Loopback IPv4/IPv6 addresses (`127.0.0.0/8`, `::1`).
    pub loopback: Vec<IpAddr>,
    /// Private LAN addresses (`10.0.0.0/8`, `192.168.0.0/16`, `172.16-31/12` excluding Docker default, ULA `fc00::/7`).
    pub lan: Vec<IpAddr>,
    /// Link-local addresses (`169.254.0.0/16`, `fe80::/10`).
    pub link_local: Vec<IpAddr>,
    /// Common virtual bridge / overlay VPN ranges (`172.17.0.0/16` Docker, `100.64.0.0/10` CGNAT/Tailscale).
    pub virtual_overlay: Vec<IpAddr>,
    /// Publicly routable unicast IPv4/IPv6 addresses.
    pub public: Vec<IpAddr>,
}

/// Classifies local or observed IP addresses into observational categories (`E11`, `E19`).
#[must_use]
pub fn classify_interface_addrs(addrs: &[IpAddr]) -> InterfaceSummary {
    let mut summary = InterfaceSummary::default();
    for &ip in addrs {
        match ip {
            IpAddr::V4(v4) => classify_v4(v4, ip, &mut summary),
            IpAddr::V6(v6) => classify_v6(v6, ip, &mut summary),
        }
    }
    summary
}

fn classify_v4(v4: Ipv4Addr, ip: IpAddr, summary: &mut InterfaceSummary) {
    let octets = v4.octets();
    if v4.is_loopback() {
        summary.loopback.push(ip);
    } else if v4.is_link_local() {
        summary.link_local.push(ip);
    } else if (octets[0] == 172 && octets[1] == 17)
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
    {
        summary.virtual_overlay.push(ip);
    } else if v4.is_private() {
        summary.lan.push(ip);
    } else if !v4.is_unspecified() && !v4.is_multicast() {
        summary.public.push(ip);
    }
}

fn classify_v6(v6: Ipv6Addr, ip: IpAddr, summary: &mut InterfaceSummary) {
    if v6.is_loopback() {
        summary.loopback.push(ip);
    } else if v6.is_unicast_link_local() {
        summary.link_local.push(ip);
    } else if v6.is_unique_local() {
        summary.lan.push(ip);
    } else if !v6.is_unspecified() && !v6.is_multicast() {
        summary.public.push(ip);
    }
}

const fn classify_route_kind(addr: &TransportAddr) -> RouteKind {
    match addr {
        TransportAddr::Ip(sock) => {
            if is_lan_ip(sock.ip()) {
                RouteKind::DirectLan
            } else {
                RouteKind::DirectInternet
            }
        }
        TransportAddr::Relay(_) => RouteKind::Relay,
        _ => RouteKind::DirectInternet,
    }
}

const fn classify_ip(ip: IpAddr) -> &'static str {
    if is_lan_ip(ip) {
        "direct · LAN"
    } else {
        "direct · internet"
    }
}

const fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}
