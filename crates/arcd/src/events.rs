//! Daemon event bus bridging `arc_core::EventSink` to JSON-RPC 2.0 client notifications.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use arc_core::{CoreEvent, EndpointId, EventSink, RateEstimator, encode_hex};
use arc_ipc::{
    ContactPresence, JSONRPC_VERSION, JsonRpcNotification, OfferChangedEvent, OfferItem,
    PairChangedEvent, RouteChangedEvent, TransferDoneEvent, TransferProgressEvent,
};
use arc_safety::sanitize_json_text;
use arc_transport_iroh::{IrohTransport, RouteTransition};
use tokio::sync::broadcast;
use tracing::debug;

const EVENT_BROADCAST_CAPACITY: usize = 256;
const MAX_REASON_WIDTH: usize = 256;
const TELEMETRY_CHUNK_BYTES: u64 = 16 * 1024;
/// A transfer whose byte count has not moved for this long is reported as stalled.
const STALL_AFTER: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct TransferTelemetryState {
    estimator: RateEstimator,
    started_at: Instant,
    peer_id: Option<EndpointId>,
    route: Option<String>,
    rtt_ms: Option<u32>,
    files_done: u64,
    files_total: u64,
    /// Byte count of the previous event and when it last changed.
    last_bytes: u64,
    last_change: Instant,
}

impl TransferTelemetryState {
    fn new() -> Self {
        Self {
            estimator: RateEstimator::with_start_ms(0),
            started_at: Instant::now(),
            peer_id: None,
            route: None,
            rtt_ms: None,
            files_done: 0,
            files_total: 1,
            last_bytes: 0,
            last_change: Instant::now(),
        }
    }
}

/// Thread-safe event sink broadcasting JSON-RPC notifications (`transfer.progress`, `transfer.done`)
/// with monotonic sequence numbers (`I06`, §6.6) and enriched telemetry (`D19`, `D20`).
#[derive(Debug)]
pub struct DaemonEventSink {
    tx: broadcast::Sender<serde_json::Value>,
    seq: AtomicU64,
    telemetry: Mutex<HashMap<String, TransferTelemetryState>>,
    history: Mutex<VecDeque<(u64, serde_json::Value)>>,
    transport: Option<IrohTransport>,
}

impl Default for DaemonEventSink {
    fn default() -> Self {
        Self::new()
    }
}

impl DaemonEventSink {
    /// Creates a new broadcast-backed event sink.
    #[must_use]
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(EVENT_BROADCAST_CAPACITY);
        Self {
            tx,
            seq: AtomicU64::new(1),
            telemetry: Mutex::new(HashMap::new()),
            history: Mutex::new(VecDeque::with_capacity(EVENT_BROADCAST_CAPACITY)),
            transport: None,
        }
    }

    /// Creates a broadcast-backed event sink wired to `transport` for route/RTT lookups.
    #[must_use]
    pub fn with_transport(transport: IrohTransport) -> Self {
        let (tx, _rx) = broadcast::channel(EVENT_BROADCAST_CAPACITY);
        Self {
            tx,
            seq: AtomicU64::new(1),
            telemetry: Mutex::new(HashMap::new()),
            history: Mutex::new(VecDeque::with_capacity(EVENT_BROADCAST_CAPACITY)),
            transport: Some(transport),
        }
    }

    /// Subscribes an IPC client connection to live daemon notifications.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<serde_json::Value> {
        self.tx.subscribe()
    }

    /// Pre-registers peer/route/file-count metadata for `transfer_id` before progress events fire.
    pub fn register_transfer_meta(
        &self,
        transfer_id: &str,
        peer_id: Option<EndpointId>,
        route: Option<String>,
        rtt_ms: Option<u32>,
        files_total: u64,
    ) {
        let mut guard = self
            .telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard
            .entry(transfer_id.to_owned())
            .or_insert_with(TransferTelemetryState::new);
        if peer_id.is_some() {
            entry.peer_id = peer_id;
        }
        if route.is_some() {
            entry.route = route;
        }
        if rtt_ms.is_some() {
            entry.rtt_ms = rtt_ms;
        }
        entry.files_total = files_total.max(1);
    }

    /// Notes which peer `transfer_id` talks to, so progress events can name the route.
    pub fn set_transfer_peer(&self, transfer_id: &str, peer: EndpointId) {
        self.telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(transfer_id.to_owned())
            .or_insert_with(TransferTelemetryState::new)
            .peer_id = Some(peer);
    }

    /// Updates observed `route` and `rtt_ms` for `transfer_id`.
    pub fn set_transfer_route(
        &self,
        transfer_id: &str,
        route: Option<String>,
        rtt_ms: Option<u32>,
    ) {
        let mut guard = self
            .telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard
            .entry(transfer_id.to_owned())
            .or_insert_with(TransferTelemetryState::new);
        if route.is_some() {
            entry.route = route;
        }
        if rtt_ms.is_some() {
            entry.rtt_ms = rtt_ms;
        }
    }

    /// Broadcasts a `"route.changed"` JSON-RPC notification when a peer route changes or upgrades.
    pub fn emit_route_changed(&self, transition: &RouteTransition) {
        let to_route = transition.to.as_str().to_owned();
        let matched_transfer = {
            let mut guard = self
                .telemetry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut first_match = None;
            for (tid, entry) in guard.iter_mut() {
                if entry.peer_id == Some(transition.peer) {
                    entry.route = Some(to_route.clone());
                    if transition.rtt_ms.is_some() {
                        entry.rtt_ms = transition.rtt_ms;
                    }
                    if first_match.is_none() {
                        first_match = Some(tid.clone());
                    }
                }
            }
            first_match
        };

        self.send_notification(
            "route.changed",
            RouteChangedEvent {
                transfer_id: matched_transfer,
                peer_id: encode_hex(&transition.peer),
                from_route: transition.from.map(|r| r.as_str().to_owned()),
                to_route,
                rtt_ms: transition.rtt_ms,
                upgraded: transition.upgraded,
            },
        );
    }

    /// Emits an enriched `transfer.progress` notification directly (e.g., for local dedup or final telemetry).
    #[allow(clippy::too_many_arguments)]
    pub fn emit_progress_update(
        &self,
        transfer_id: &str,
        state: &str,
        bytes_transferred: u64,
        total_bytes: u64,
        files_done: u64,
        files_total: u64,
        route: Option<String>,
        rtt_ms: Option<u32>,
    ) {
        let event = self.build_progress_event(
            transfer_id,
            state,
            bytes_transferred,
            total_bytes,
            Some(files_done),
            Some(files_total),
            route,
            rtt_ms,
        );
        self.send_notification("transfer.progress", event);
    }

    /// Emits a sanitized `"offer.received"` event for pending inbound offers (§6.6).
    pub fn emit_offer_received(&self, item: OfferItem) {
        self.send_notification("offer.received", item);
    }

    /// Peer a tracked transfer talks to, when known.
    #[must_use]
    pub fn transfer_peer(&self, transfer_id: &str) -> Option<EndpointId> {
        self.telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(transfer_id)
            .and_then(|state| state.peer_id)
    }

    /// Announces a change in whether a paired contact is reachable (`"contact.presence"`).
    pub fn emit_contact_presence(&self, presence: ContactPresence) {
        self.send_notification("contact.presence", presence);
    }

    /// Announces a new stage of a pairing (`"pair.changed"`).
    pub fn emit_pair_changed(&self, event: PairChangedEvent) {
        self.send_notification("pair.changed", event);
    }

    /// Replays retained notification envelopes with `seq > since_seq` (`I06` resume cursor).
    #[must_use]
    pub fn replay_since(&self, since_seq: u64) -> (u64, Vec<serde_json::Value>) {
        let latest = self.seq.load(Ordering::SeqCst).saturating_sub(1);
        let guard = self
            .history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let events = guard
            .iter()
            .filter(|&(seq, _)| *seq > since_seq)
            .map(|(_, val)| val.clone())
            .collect();
        (latest, events)
    }

    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::SeqCst)
    }

    fn send_notification<T: serde::Serialize>(&self, method: &str, params: T) {
        let seq = self.next_seq();
        let notif = JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            method: method.to_owned(),
            seq: Some(seq),
            params: Some(params),
        };
        if let Ok(val) = serde_json::to_value(notif) {
            // Running progress is superseded within a second. Retaining it would push the
            // events a client must not miss out of the replay buffer.
            if !is_running_progress(&val) {
                let mut hist = self
                    .history
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if hist.len() >= EVENT_BROADCAST_CAPACITY {
                    let _ = hist.pop_front();
                }
                hist.push_back((seq, val.clone()));
            }
            let _ = self.tx.send(val);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_progress_event(
        &self,
        transfer_id: &str,
        state: &str,
        bytes_transferred: u64,
        total_bytes: u64,
        files_done_override: Option<u64>,
        files_total_override: Option<u64>,
        route_override: Option<String>,
        rtt_override: Option<u32>,
    ) -> TransferProgressEvent {
        let mut guard = self
            .telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard
            .entry(transfer_id.to_owned())
            .or_insert_with(TransferTelemetryState::new);

        if let Some(done) = files_done_override {
            entry.files_done = done;
        }
        if let Some(total) = files_total_override {
            entry.files_total = total.max(1);
        }
        let live = entry
            .peer_id
            .and_then(|peer| self.transport.as_ref()?.cached_peer_telemetry(peer));
        if let Some(tel) = live {
            entry.route = Some(tel.route);
            entry.rtt_ms = tel.rtt_ms.or(entry.rtt_ms);
        }
        if let Some(r) = route_override {
            entry.route = Some(r);
        }
        if let Some(rtt) = rtt_override {
            entry.rtt_ms = Some(rtt);
        }

        if bytes_transferred != entry.last_bytes {
            entry.last_change = Instant::now();
        }
        let first_bytes = entry.last_bytes == 0 && bytes_transferred > 0;
        entry.last_bytes = bytes_transferred;
        let remaining = bytes_transferred < total_bytes;
        let stalled = remaining && entry.last_change.elapsed() >= STALL_AFTER;

        let elapsed_ms = u64::try_from(entry.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        let sample_ms = if bytes_transferred > 0 {
            elapsed_ms.max(1)
        } else {
            elapsed_ms
        };
        // The first count may include bytes kept from an earlier attempt, which did not
        // travel during this one.
        if first_bytes && remaining {
            entry.estimator.rebase(bytes_transferred, sample_ms);
        }
        entry
            .estimator
            .record(bytes_transferred, total_bytes, sample_ms);

        let chunks_verified = if bytes_transferred > 0 && bytes_transferred == total_bytes {
            bytes_transferred.div_ceil(TELEMETRY_CHUNK_BYTES)
        } else {
            bytes_transferred / TELEMETRY_CHUNK_BYTES
        };

        let mut snap = entry.estimator.snapshot(
            transfer_id,
            state,
            bytes_transferred,
            total_bytes,
            chunks_verified,
        );

        snap.route.clone_from(&entry.route);
        snap.rtt_ms = entry.rtt_ms;

        TransferProgressEvent {
            transfer_id: snap.transfer_id,
            state: snap.state,
            bytes_transferred: snap.bytes_transferred,
            total_bytes: snap.total_bytes,
            files_done: entry.files_done,
            files_total: entry.files_total,
            route: snap.route,
            rtt_ms: snap.rtt_ms,
            throughput_bytes_per_sec: Some(if stalled { 0 } else { snap.throughput_bps }),
            eta_secs: if stalled { None } else { snap.eta_secs },
            stalled: Some(stalled),
            chunks_verified: Some(snap.chunks_verified),
        }
    }

    fn clear_transfer(&self, transfer_id: &str) {
        let mut guard = self
            .telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(transfer_id);
    }
}

/// A `transfer.progress` notification of a transfer that is still moving bytes.
fn is_running_progress(notification: &serde_json::Value) -> bool {
    let params = &notification["params"];
    notification["method"] == "transfer.progress"
        && matches!(params["state"].as_str(), Some("transferring" | "sending"))
        && params["bytesTransferred"].as_u64() < params["totalBytes"].as_u64()
}

impl EventSink for DaemonEventSink {
    fn emit(&self, event: CoreEvent) {
        match event {
            CoreEvent::TransferProgress {
                transfer_id,
                state,
                bytes_transferred,
                total_bytes,
            } => {
                let payload = self.build_progress_event(
                    &transfer_id,
                    state,
                    bytes_transferred,
                    total_bytes,
                    None,
                    None,
                    None,
                    None,
                );
                self.send_notification("transfer.progress", payload);
            }
            CoreEvent::TransferComplete {
                transfer_id,
                files_received,
                bytes_received,
            } => {
                self.clear_transfer(&transfer_id);
                self.send_notification(
                    "transfer.done",
                    TransferDoneEvent {
                        transfer_id,
                        ok: true,
                        files_transferred: files_received,
                        bytes_transferred: bytes_received,
                        error: None,
                    },
                );
            }
            CoreEvent::TransferFailed {
                transfer_id,
                reason,
            } => {
                self.clear_transfer(&transfer_id);
                self.send_notification(
                    "transfer.done",
                    TransferDoneEvent {
                        transfer_id,
                        ok: false,
                        files_transferred: 0,
                        bytes_transferred: 0,
                        error: Some(sanitize_json_text(&reason, MAX_REASON_WIDTH)),
                    },
                );
            }
            CoreEvent::OfferReceived {
                offer_id,
                file_count,
                total_bytes,
                ..
            } => {
                debug!(
                    offer_id = %arc_core::encode_hex(&offer_id),
                    file_count,
                    total_bytes,
                    "offer received"
                );
            }
            CoreEvent::OfferStateChanged {
                offer_id,
                state,
                reason,
            } => {
                self.send_notification(
                    "offer.changed",
                    OfferChangedEvent {
                        offer_id: encode_hex(&offer_id),
                        state: state.to_owned(),
                        reason: reason.map(|r| sanitize_json_text(&r, MAX_REASON_WIDTH)),
                    },
                );
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn progress(bytes: u64) -> CoreEvent {
        CoreEvent::TransferProgress {
            transfer_id: "t".to_owned(),
            state: "transferring",
            bytes_transferred: bytes,
            total_bytes: 1_000_000,
        }
    }

    #[test]
    fn running_progress_reaches_subscribers_but_is_not_replayed() {
        let sink = DaemonEventSink::new();
        let mut events = sink.subscribe();
        sink.emit(progress(500_000));

        let live = events.try_recv().unwrap();
        assert_eq!(live["params"]["bytesTransferred"], 500_000);
        assert_eq!(sink.replay_since(0).1.len(), 0);

        sink.emit(progress(1_000_000));
        assert_eq!(sink.replay_since(0).1.len(), 1);
    }

    #[test]
    fn resumed_bytes_do_not_count_as_throughput() {
        let sink = DaemonEventSink::new();
        let mut events = sink.subscribe();
        sink.emit(progress(0));
        sink.emit(progress(900_000));
        let _ = events.try_recv().unwrap();
        let resumed = events.try_recv().unwrap();
        assert_eq!(resumed["params"]["throughputBytesPerSec"], 0);
        assert_eq!(resumed["params"]["stalled"], false);
    }

    #[test]
    fn a_transfer_that_stops_moving_is_reported_stalled() {
        let sink = DaemonEventSink::new();
        let mut events = sink.subscribe();
        sink.emit(progress(500_000));
        sink.telemetry
            .lock()
            .unwrap()
            .get_mut("t")
            .unwrap()
            .last_change -= STALL_AFTER;
        sink.emit(progress(500_000));
        let _ = events.try_recv().unwrap();
        assert_eq!(events.try_recv().unwrap()["params"]["stalled"], true);
    }
}
