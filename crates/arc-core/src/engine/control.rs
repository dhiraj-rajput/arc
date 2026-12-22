//! Transfer control (pause, resume, cancel) and history queries.

use arc_safety::verify_unchanged;
use arc_storage::HistoryRecord;

use super::{
    ArcEngine, Clock, CoreError, CoreEvent, DataPlane, EventSink, Fs, TrackedTransfer,
    TransferLifecycle, TransferSnapshot, Transport,
};
use crate::state::{OfferDirection, decode_hex};
use crate::telemetry::RateEstimator;

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Pauses an active transfer (`D12`), persisting paused state when [`arc_storage::ArcStore`] is attached.
    ///
    /// Rejects pausing once a transfer has entered `Verifying` or any terminal state.
    pub fn pause_transfer(&self, transfer_id: &str) -> Result<TransferSnapshot, CoreError> {
        let now = self.clock.now_unix();
        let snap = {
            let mut guard = self.lock_state();
            if let Some(entry) = guard.transfers.get_mut(transfer_id) {
                if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                    return Err(CoreError::AlreadyCancelled {
                        transfer_id: transfer_id.to_owned(),
                    });
                }
                if entry.state.is_terminal() || entry.state == TransferLifecycle::Verifying {
                    return Err(CoreError::InvalidStateTransition {
                        offer_id: transfer_id.to_owned(),
                        from: entry.state.label(),
                        to: TransferLifecycle::Paused.label(),
                    });
                }
                entry.paused = true;
                entry.state = TransferLifecycle::Paused;
                entry.notify.notify_waiters();
                entry.snapshot()
            } else {
                drop(guard);
                let Some(store) = &self.store else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let Some(rec) = store.get_resume(transfer_id)? else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let mut tracked = TrackedTransfer::new(rec.transfer_id, rec.total_bytes, now);
                tracked.paused = true;
                tracked.state = TransferLifecycle::Paused;
                let snap = tracked.snapshot();
                let mut guard = self.lock_state();
                guard.transfers.insert(transfer_id.to_owned(), tracked);
                snap
            }
        };

        if let Some(store) = &self.store {
            let _ = store.set_paused(transfer_id, true, now)?;
        }

        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.to_owned(),
            state: TransferLifecycle::Paused.label(),
            bytes_transferred: snap.bytes_transferred,
            total_bytes: snap.total_bytes,
        });

        Ok(snap)
    }

    /// Resumes a paused transfer (`D12`), rejecting resume if any source file drifted (`D13`).
    ///
    /// For a persisted-only paused transfer (not currently active in memory after a daemon restart),
    /// flips `paused = false` in [`arc_storage::ArcStore`] and returns a `"queued"` snapshot
    /// without fabricating a phantom active download task.
    pub fn resume_transfer(&self, transfer_id: &str) -> Result<TransferSnapshot, CoreError> {
        let now = self.clock.now_unix();
        let in_memory_sources = {
            let guard = self.lock_state();
            if let Some(entry) = guard.transfers.get(transfer_id) {
                if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                    return Err(CoreError::AlreadyCancelled {
                        transfer_id: transfer_id.to_owned(),
                    });
                }
                if entry.state.is_terminal() || entry.state == TransferLifecycle::Verifying {
                    return Err(CoreError::InvalidStateTransition {
                        offer_id: transfer_id.to_owned(),
                        from: entry.state.label(),
                        to: TransferLifecycle::Active.label(),
                    });
                }
                Some(entry.source_files.clone())
            } else {
                None
            }
        };

        let Some(source_files) = in_memory_sources else {
            return self.resume_persisted_only(transfer_id, now);
        };

        for (src_path, fp) in source_files {
            match verify_unchanged(&src_path, &fp) {
                Ok(()) => {}
                Err(
                    arc_safety::SafetyError::SourceChanged { path }
                    | arc_safety::SafetyError::SourceDeleted { path },
                ) => return Err(CoreError::SourceDrift { path }),
                Err(other) => return Err(CoreError::Safety(other)),
            }
        }

        if let Some(store) = &self.store {
            let _ = store.set_paused(transfer_id, false, now)?;
        }

        let snap = {
            let mut guard = self.lock_state();
            let entry = guard.transfers.get_mut(transfer_id).ok_or_else(|| {
                CoreError::TransferNotFound {
                    transfer_id: transfer_id.to_owned(),
                }
            })?;
            if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                return Err(CoreError::AlreadyCancelled {
                    transfer_id: transfer_id.to_owned(),
                });
            }
            if entry.state.is_terminal() || entry.state == TransferLifecycle::Verifying {
                return Err(CoreError::InvalidStateTransition {
                    offer_id: transfer_id.to_owned(),
                    from: entry.state.label(),
                    to: TransferLifecycle::Active.label(),
                });
            }
            entry.paused = false;
            entry.state = TransferLifecycle::Active;
            entry.notify.notify_waiters();
            entry.snapshot()
        };

        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.to_owned(),
            state: TransferLifecycle::Active.label(),
            bytes_transferred: snap.bytes_transferred,
            total_bytes: snap.total_bytes,
        });

        Ok(snap)
    }

    fn resume_persisted_only(
        &self,
        transfer_id: &str,
        now: u64,
    ) -> Result<TransferSnapshot, CoreError> {
        let Some(store) = &self.store else {
            return Err(CoreError::TransferNotFound {
                transfer_id: transfer_id.to_owned(),
            });
        };
        let Some(rec) = store.get_resume(transfer_id)? else {
            return Err(CoreError::TransferNotFound {
                transfer_id: transfer_id.to_owned(),
            });
        };
        let _ = store.set_paused(transfer_id, false, now)?;

        let snap = RateEstimator::with_start_ms(now.saturating_mul(1000)).snapshot(
            rec.transfer_id,
            TransferLifecycle::Queued.label(),
            0,
            rec.total_bytes,
            0,
        );
        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.to_owned(),
            state: TransferLifecycle::Queued.label(),
            bytes_transferred: 0,
            total_bytes: rec.total_bytes,
        });
        Ok(snap)
    }

    /// Atomically cancels an active, paused, or persisted post-restart transfer (`D10`–`D11`).
    pub fn cancel_transfer(&self, transfer_id: &str) -> Result<TransferSnapshot, CoreError> {
        let now = self.clock.now_unix();
        let snap = {
            let mut guard = self.lock_state();
            if let Some(entry) = guard.transfers.get_mut(transfer_id) {
                if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                    return Err(CoreError::AlreadyCancelled {
                        transfer_id: transfer_id.to_owned(),
                    });
                }
                if entry.state.is_terminal() || entry.state == TransferLifecycle::Verifying {
                    return Err(CoreError::InvalidStateTransition {
                        offer_id: transfer_id.to_owned(),
                        from: entry.state.label(),
                        to: TransferLifecycle::Cancelled.label(),
                    });
                }
                entry.mark_cancelled();
                entry.snapshot()
            } else {
                drop(guard);
                let Some(store) = &self.store else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let Some(rec) = store.get_resume(transfer_id)? else {
                    return Err(CoreError::TransferNotFound {
                        transfer_id: transfer_id.to_owned(),
                    });
                };
                let mut tracked = TrackedTransfer::new(rec.transfer_id, rec.total_bytes, now);
                tracked.mark_cancelled();
                let snap = tracked.snapshot();
                let mut guard = self.lock_state();
                guard.transfers.insert(transfer_id.to_owned(), tracked);
                snap
            }
        };

        if let Some(store) = &self.store {
            let _ = store.remove_resume(transfer_id);
        }

        self.events.emit(CoreEvent::TransferFailed {
            transfer_id: transfer_id.to_owned(),
            reason: "transfer cancelled".to_owned(),
        });

        Ok(snap)
    }

    /// Cancels whatever `id` names: a running transfer, persisted resume, or an offer in either
    /// direction. Notifies the peer for offers and revokes staged shares on outbound cancels.
    pub async fn cancel(&self, id: &str) -> Result<TransferSnapshot, CoreError> {
        let offer = decode_hex::<16>(id).and_then(|offer_id| self.get_offer(&offer_id));
        let Some(offer) = offer.filter(|o| !o.state.is_terminal()) else {
            let outbound_root = {
                let guard = self.lock_state();
                guard
                    .transfers
                    .get(id)
                    .filter(|t| t.outbound)
                    .and_then(|t| t.root_hash)
            };
            let snap = self.cancel_transfer(id)?;
            if let Some(root_hash) = outbound_root {
                let _ = self.data_plane.revoke_share(root_hash).await;
            }
            return Ok(snap);
        };
        let offer_id = offer.summary.offer_id;
        let downloading = offer.direction == OfferDirection::Inbound
            && self.lock_state().in_flight.contains_key(id);
        if downloading {
            // The running download notices, records the outcome and informs the sender.
            return self.cancel_transfer(id);
        }
        self.cancel_offer(offer_id).await?;
        self.transfer_snapshot(id).map_or_else(
            || {
                let mut tracked = TrackedTransfer::new(id.to_owned(), offer.summary.total_bytes, 0);
                tracked.state = TransferLifecycle::Cancelled;
                Ok(tracked.snapshot())
            },
            Ok,
        )
    }

    /// Returns up to `limit` transfer history entries newest-first (`arc history`).
    pub fn list_history(&self, limit: usize) -> Result<Vec<HistoryRecord>, CoreError> {
        let Some(store) = &self.store else {
            return Ok(Vec::new());
        };
        Ok(store.list_history(limit)?)
    }
}
