//! `ArcEngine` coordinating state transitions, `arc-proto`, `arc-safety`, `arc-storage`,
//! `Transport`, `DataPlane`, `Clock`, `Fs`, and `EventSink`.

mod control;
mod dedup;
mod fetch;
mod finalize;
mod in_flight;
mod lifecycle;
mod offers;
mod outcome;
mod resume;
mod send;
mod tracked;
mod upload;
mod util;
mod verify;

use std::sync::{Arc, Mutex};

use arc_storage::ArcStore;

use crate::error::CoreError;
use crate::state::{
    DEFAULT_OFFER_TTL_SECS, InboundInsertOutcome, OfferRecord, OfferState, encode_hex,
};
use crate::telemetry::TransferSnapshot;
use crate::traits::{
    Clock, CoreEvent, DataPlane, EndpointId, EventSink, FetchResult, Fs, OfferId, ProbeCheck,
    RootHash, Transport,
};
use tracked::{EngineState, TrackedTransfer, TransferLifecycle};

pub use outcome::{GetOutcome, OfferAction, SendOutcome, SendOutcomeState, VerifyOutcome};
pub use resume::InterruptedDownload;
pub use upload::UploadReport;
pub use util::parse_endpoint_id;

/// Maximum display width applied to remote untrusted strings in events/logs.
pub const DISPLAY_WIDTH_CAP: usize = 128;

/// Pure, `iroh`-free transfer and offer coordinator.
#[derive(Debug)]
pub struct ArcEngine<T, D, C, F, E> {
    transport: T,
    data_plane: D,
    clock: C,
    fs: F,
    events: E,
    store: Option<Arc<ArcStore>>,
    state: Mutex<EngineState>,
}

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Constructs a new [`ArcEngine`] from its injected dependencies.
    #[must_use]
    pub fn new(transport: T, data_plane: D, clock: C, fs: F, events: E) -> Self {
        Self {
            transport,
            data_plane,
            clock,
            fs,
            events,
            store: None,
            state: Mutex::new(EngineState::default()),
        }
    }

    /// Attaches an optional [`ArcStore`] for persistent resume state, history, and verification.
    #[must_use]
    pub fn with_store(mut self, store: Arc<ArcStore>) -> Self {
        self.store = Some(store);
        self
    }

    /// Returns the attached [`ArcStore`], if any.
    #[must_use]
    pub const fn store(&self) -> Option<&Arc<ArcStore>> {
        self.store.as_ref()
    }

    /// Returns a reference to the underlying [`Transport`].
    #[must_use]
    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// Returns a reference to the underlying [`DataPlane`].
    #[must_use]
    pub const fn data_plane(&self) -> &D {
        &self.data_plane
    }

    /// Returns a reference to the underlying [`Clock`].
    #[must_use]
    pub const fn clock(&self) -> &C {
        &self.clock
    }

    /// Returns a reference to the underlying [`Fs`].
    #[must_use]
    pub const fn fs(&self) -> &F {
        &self.fs
    }

    /// Returns a reference to the underlying [`EventSink`].
    #[must_use]
    pub const fn events(&self) -> &E {
        &self.events
    }

    /// Returns the local endpoint ID reported by [`Transport::endpoint_id`].
    #[must_use]
    pub fn endpoint_id(&self) -> EndpointId {
        self.transport.endpoint_id()
    }

    /// Runs transport-level diagnostics for `arc doctor`.
    pub async fn doctor(&self) -> Result<Vec<ProbeCheck>, CoreError> {
        self.transport.doctor_probe().await
    }

    /// Returns a snapshot of currently pending inbound offers.
    #[must_use]
    pub fn pending_offers(&self) -> Vec<OfferRecord> {
        let guard = self.lock_state();
        guard.offers.pending_offers()
    }

    /// Returns the tracked state of `offer_id`, if present.
    #[must_use]
    pub fn offer_state(&self, offer_id: &OfferId) -> Option<OfferState> {
        let guard = self.lock_state();
        guard.offers.get(offer_id).map(|r| r.state.clone())
    }

    /// Returns the current [`TransferSnapshot`] for `transfer_id`, if tracked.
    #[must_use]
    pub fn transfer_snapshot(&self, transfer_id: &str) -> Option<TransferSnapshot> {
        let guard = self.lock_state();
        guard
            .transfers
            .get(transfer_id)
            .map(TrackedTransfer::snapshot)
    }

    /// Returns a snapshot of every tracked transfer, each with `true` when this node serves it.
    #[must_use]
    pub fn transfer_snapshots(&self) -> Vec<(TransferSnapshot, bool)> {
        let guard = self.lock_state();
        guard
            .transfers
            .values()
            .map(|t| (t.snapshot(), t.outbound))
            .collect()
    }

    /// Sweeps expired offers and emits `OfferStateChanged` events for each.
    pub fn sweep_expired(&self) -> Vec<OfferId> {
        let now = self.clock.now_unix();
        let expired = {
            let mut guard = self.lock_state();
            let expired = guard.offers.sweep_expired(now);
            for id in &expired {
                guard.lan_only_offers.remove(id);
            }
            expired
        };
        for id in &expired {
            self.forget_pending_offer(id);
            self.events.emit(CoreEvent::OfferStateChanged {
                offer_id: *id,
                state: OfferState::Expired.label(),
                reason: Some("offer expired".to_owned()),
            });
        }
        expired
    }

    /// Looks up a single tracked offer record by `offer_id`.
    #[must_use]
    pub fn get_offer(&self, offer_id: &OfferId) -> Option<OfferRecord> {
        let guard = self.lock_state();
        guard.offers.get(offer_id).cloned()
    }

    /// Immediately cancels all non-terminal offers and active transfers belonging to any revoked
    /// endpoint in `peer_endpoints` (`F05`, `G10`). Returns cancelled offer IDs.
    pub fn revoke_peer_abort_active(&self, peer_endpoints: &[EndpointId]) -> Vec<OfferId> {
        let now = self.clock.now_unix();
        let cancelled = {
            let mut guard = self.lock_state();
            let matching_offers = guard.offers.non_terminal_offers_for_peers(peer_endpoints);

            let mut aborted = Vec::new();
            for oid in matching_offers {
                if guard
                    .offers
                    .transition(&oid, OfferState::Cancelled, now)
                    .is_ok()
                {
                    guard.lan_only_offers.remove(&oid);
                    let tid = encode_hex(&oid);
                    if let Some(entry) = guard.transfers.get_mut(&tid) {
                        entry.mark_cancelled();
                    }
                    aborted.push(oid);
                }
            }
            aborted
        };

        for oid in &cancelled {
            self.forget_pending_offer(oid);
            self.events.emit(CoreEvent::OfferStateChanged {
                offer_id: *oid,
                state: OfferState::Cancelled.label(),
                reason: Some("contact or device revoked".to_owned()),
            });
        }
        cancelled
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, EngineState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
