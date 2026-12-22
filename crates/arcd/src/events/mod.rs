//! Daemon event bus bridging `arc_core::EventSink` to JSON-RPC 2.0 client notifications.

mod emit;
mod telemetry;

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use arc_ipc::{JSONRPC_VERSION, JsonRpcNotification};
use arc_transport_iroh::IrohTransport;
use tokio::sync::broadcast;

use telemetry::TransferTelemetryState;

const EVENT_BROADCAST_CAPACITY: usize = 256;
const MAX_REASON_WIDTH: usize = 256;

#[derive(Debug)]
struct EventHistory {
    next_seq: u64,
    entries: VecDeque<(u64, serde_json::Value)>,
}

impl EventHistory {
    fn new() -> Self {
        Self {
            next_seq: 1,
            entries: VecDeque::with_capacity(EVENT_BROADCAST_CAPACITY),
        }
    }
}

/// Thread-safe event sink broadcasting JSON-RPC notifications (`transfer.progress`, `transfer.done`)
/// with monotonic sequence numbers (`I06`, §6.6) and enriched telemetry (`D19`, `D20`).
#[derive(Debug)]
pub struct DaemonEventSink {
    tx: broadcast::Sender<serde_json::Value>,
    telemetry: Mutex<HashMap<String, TransferTelemetryState>>,
    history: Mutex<EventHistory>,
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
            telemetry: Mutex::new(HashMap::new()),
            history: Mutex::new(EventHistory::new()),
            transport: None,
        }
    }

    /// Creates a broadcast-backed event sink wired to `transport` for route/RTT lookups.
    #[must_use]
    pub fn with_transport(transport: IrohTransport) -> Self {
        let (tx, _rx) = broadcast::channel(EVENT_BROADCAST_CAPACITY);
        Self {
            tx,
            telemetry: Mutex::new(HashMap::new()),
            history: Mutex::new(EventHistory::new()),
            transport: Some(transport),
        }
    }

    /// Subscribes an IPC client connection to live daemon notifications.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<serde_json::Value> {
        self.tx.subscribe()
    }

    /// Replays retained notification envelopes with `seq > since_seq` (`I06` resume cursor).
    #[must_use]
    pub fn replay_since(&self, since_seq: u64) -> (u64, Vec<serde_json::Value>) {
        let guard = self
            .history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let latest = guard.next_seq.saturating_sub(1);
        let events = guard
            .entries
            .iter()
            .filter(|&(seq, _)| *seq > since_seq)
            .map(|(_, val)| val.clone())
            .collect();
        (latest, events)
    }

    pub(super) fn send_notification<T: serde::Serialize>(&self, method: &str, params: T) {
        let Ok(params_val) = serde_json::to_value(params) else {
            return;
        };
        let val = {
            let mut hist = self
                .history
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let seq = hist.next_seq;
            hist.next_seq = hist.next_seq.saturating_add(1);
            let notif = JsonRpcNotification {
                jsonrpc: JSONRPC_VERSION.to_owned(),
                method: method.to_owned(),
                seq: Some(seq),
                params: Some(params_val),
            };
            let Ok(val) = serde_json::to_value(notif) else {
                return;
            };
            // Running progress is superseded within a second. Retaining it would push the
            // events a client must not miss out of the replay buffer.
            if !is_running_progress(&val) {
                if hist.entries.len() >= EVENT_BROADCAST_CAPACITY {
                    let _ = hist.entries.pop_front();
                }
                hist.entries.push_back((seq, val.clone()));
            }
            val
        };
        let _ = self.tx.send(val);
    }
}

/// A `transfer.progress` notification of a transfer that is still moving bytes.
fn is_running_progress(notification: &serde_json::Value) -> bool {
    let params = &notification["params"];
    notification["method"] == "transfer.progress"
        && matches!(params["state"].as_str(), Some("transferring" | "sending"))
        && params["bytesTransferred"].as_u64() < params["totalBytes"].as_u64()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use arc_core::{CoreEvent, EventSink};
    use telemetry::STALL_AFTER;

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
    fn fresh_transfer_first_chunk_reports_throughput() {
        let sink = DaemonEventSink::new();
        let mut events = sink.subscribe();
        sink.emit(progress(0));
        sink.emit(progress(500_000));
        let _ = events.try_recv().unwrap();
        let chunk = events.try_recv().unwrap();
        assert!(
            chunk["params"]["throughputBytesPerSec"]
                .as_u64()
                .unwrap_or(0)
                > 0
        );
        assert_eq!(chunk["params"]["stalled"], false);
    }

    #[test]
    fn resumed_bytes_do_not_count_as_throughput() {
        let sink = DaemonEventSink::new();
        let mut events = sink.subscribe();
        sink.mark_transfer_resumed("t");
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
        let past = sink
            .telemetry
            .lock()
            .unwrap()
            .get("t")
            .unwrap()
            .last_change
            .checked_sub(STALL_AFTER)
            .unwrap();
        sink.telemetry
            .lock()
            .unwrap()
            .get_mut("t")
            .unwrap()
            .last_change = past;
        sink.emit(progress(500_000));
        let _ = events.try_recv().unwrap();
        assert_eq!(events.try_recv().unwrap()["params"]["stalled"], true);
    }
}
