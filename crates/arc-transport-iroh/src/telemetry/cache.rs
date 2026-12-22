//! Bounded peer path telemetry cache and route-transition broadcaster.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use arc_core::EndpointId;
use iroh::endpoint::Connection;
use tokio::sync::broadcast;

use super::classify::RouteKind;
use super::telemetry_from_connection;

const ROUTE_EVENT_CHANNEL_CAP: usize = 128;
const MAX_TELEMETRY_ENTRIES: usize = 512;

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

#[derive(Debug, Default)]
struct BoundedTelemetryMap {
    map: HashMap<EndpointId, (RouteKind, PathTelemetry)>,
    order: VecDeque<EndpointId>,
}

impl BoundedTelemetryMap {
    fn get(&self, peer: &EndpointId) -> Option<&(RouteKind, PathTelemetry)> {
        self.map.get(peer)
    }

    fn insert(&mut self, peer: EndpointId, value: (RouteKind, PathTelemetry)) {
        if let Some(existing) = self.map.get_mut(&peer) {
            *existing = value;
            return;
        }
        while self.map.len() >= MAX_TELEMETRY_ENTRIES {
            let Some(oldest) = self.order.pop_front() else {
                self.map.clear();
                break;
            };
            self.map.remove(&oldest);
        }
        self.order.push_back(peer);
        self.map.insert(peer, value);
    }
}

#[derive(Debug)]
pub(crate) struct TelemetryCache {
    entries: Mutex<BoundedTelemetryMap>,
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
            entries: Mutex::new(BoundedTelemetryMap::default()),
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
