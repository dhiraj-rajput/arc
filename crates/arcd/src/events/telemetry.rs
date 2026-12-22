//! Per-transfer rate, route, RTT, and stall telemetry state.

use std::time::{Duration, Instant};

use arc_core::{EndpointId, RateEstimator};
use arc_ipc::TransferProgressEvent;

use super::DaemonEventSink;

const TELEMETRY_CHUNK_BYTES: u64 = 16 * 1024;
/// A transfer whose byte count has not moved for this long is reported as stalled.
pub(super) const STALL_AFTER: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(super) struct TransferTelemetryState {
    pub(super) estimator: RateEstimator,
    pub(super) started_at: Instant,
    pub(super) peer_id: Option<EndpointId>,
    pub(super) route: Option<String>,
    pub(super) rtt_ms: Option<u32>,
    pub(super) files_done: u64,
    pub(super) files_total: u64,
    /// Byte count of the previous event and when it last changed.
    pub(super) last_bytes: u64,
    pub(super) last_change: Instant,
    /// `true` when this transfer was resumed from persisted state so pre-existing bytes
    /// on the first progress report are rebased rather than inflating throughput.
    pub(super) resumed: bool,
}

impl TransferTelemetryState {
    pub(super) fn new() -> Self {
        let now = Instant::now();
        Self {
            estimator: RateEstimator::with_start_ms(0),
            started_at: now,
            peer_id: None,
            route: None,
            rtt_ms: None,
            files_done: 0,
            files_total: 1,
            last_bytes: 0,
            last_change: now,
            resumed: false,
        }
    }
}

impl DaemonEventSink {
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

    /// Marks `transfer_id` as resumed from an earlier attempt so pre-existing bytes on the
    /// first non-zero progress sample are rebased instead of counting toward throughput.
    pub fn mark_transfer_resumed(&self, transfer_id: &str) {
        self.telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(transfer_id.to_owned())
            .or_insert_with(TransferTelemetryState::new)
            .resumed = true;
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

    /// Peer a tracked transfer talks to, when known.
    #[must_use]
    pub fn transfer_peer(&self, transfer_id: &str) -> Option<EndpointId> {
        self.telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(transfer_id)
            .and_then(|state| state.peer_id)
    }

    /// Removes telemetry state for `transfer_id` (used on completion or early failure).
    pub fn clear_transfer(&self, transfer_id: &str) {
        let mut guard = self
            .telemetry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(transfer_id);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_progress_event(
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
        // Only rebase on resumed transfers so fresh transfers report throughput on the first chunk.
        if entry.resumed && first_bytes && remaining {
            entry.estimator.rebase(bytes_transferred, sample_ms);
            entry.resumed = false;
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
}
