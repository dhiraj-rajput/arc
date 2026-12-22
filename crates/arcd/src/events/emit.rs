//! Notification emission helpers and `arc_core::EventSink` implementation.

use arc_core::{CoreEvent, EventSink, encode_hex};
use arc_ipc::{
    ContactPresence, OfferChangedEvent, OfferItem, PairChangedEvent, RouteChangedEvent,
    TransferDoneEvent,
};
use arc_safety::sanitize_json_text;
use arc_transport_iroh::RouteTransition;
use tracing::debug;

use super::{DaemonEventSink, MAX_REASON_WIDTH};

impl DaemonEventSink {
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

    /// Announces a change in whether a paired contact is reachable (`"contact.presence"`).
    pub fn emit_contact_presence(&self, presence: ContactPresence) {
        self.send_notification("contact.presence", presence);
    }

    /// Announces a new stage of a pairing (`"pair.changed"`).
    pub fn emit_pair_changed(&self, event: PairChangedEvent) {
        self.send_notification("pair.changed", event);
    }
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
                    offer_id = %encode_hex(&offer_id),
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
