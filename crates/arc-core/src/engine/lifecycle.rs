//! State changes of offers and transfers, including pause, cancel, and verification gates.

use std::sync::Arc;

use arc_safety::sanitize_display;
use arc_storage::HistoryRecord;

use super::{ArcEngine, DISPLAY_WIDTH_CAP, TrackedTransfer, TransferLifecycle};
use crate::error::CoreError;
use crate::state::{OfferRecord, OfferState};
use crate::traits::{Clock, CoreEvent, DataPlane, EventSink, FetchResult, Fs, OfferId, Transport};

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    pub(super) fn transition_offer(
        &self,
        offer_id: &OfferId,
        next: OfferState,
    ) -> Result<OfferRecord, CoreError> {
        let now = self.clock.now_unix();
        let result = {
            let mut guard = self.lock_state();
            let res = guard.offers.transition(offer_id, next, now);
            let finished = match &res {
                Ok(record) => record.state.is_terminal(),
                Err(err) => matches!(err, CoreError::OfferExpired { .. }),
            };
            if finished {
                guard.lan_only_offers.remove(offer_id);
            }
            res
        };
        let finished = match &result {
            Ok(record) => record.state.is_terminal(),
            Err(err) => matches!(err, CoreError::OfferExpired { .. }),
        };
        if finished {
            self.forget_pending_offer(offer_id);
        }
        result
    }

    /// Returns whether control messages for `offer_id` must enforce `lan_only`.
    pub(super) fn offer_lan_only(&self, offer_id: &OfferId) -> bool {
        if self.transport.is_lan_only() {
            return true;
        }
        let guard = self.lock_state();
        guard
            .lan_only_offers
            .get(offer_id)
            .copied()
            .unwrap_or(false)
    }

    pub(super) fn fail_offer(&self, offer_id: &OfferId, reason: &str) {
        let safe_reason = sanitize_display(reason, DISPLAY_WIDTH_CAP);
        let _ = self.transition_offer(
            offer_id,
            OfferState::Failed {
                reason: safe_reason.clone(),
            },
        );
        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id: *offer_id,
            state: "failed",
            reason: Some(safe_reason),
        });
    }

    /// Waits until `ready` holds for the tracked transfer. Returns `false` if it is unknown.
    pub(super) async fn wait_for_transfer(
        &self,
        transfer_id: &str,
        ready: impl Fn(&TrackedTransfer) -> bool + Send,
    ) -> bool {
        let Some(notify) = self
            .lock_state()
            .transfers
            .get(transfer_id)
            .map(|entry| Arc::clone(&entry.notify))
        else {
            return false;
        };
        loop {
            // Register before checking so a change between the check and the await is not lost.
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            match self.lock_state().transfers.get(transfer_id) {
                Some(entry) if !ready(entry) => {}
                Some(_) => return true,
                None => return false,
            }
            notified.await;
        }
    }

    pub(super) async fn wait_if_paused(&self, transfer_id: &str) -> Result<(), CoreError> {
        self.wait_for_transfer(transfer_id, |t| t.cancelled || !t.paused)
            .await;
        let cancelled = self
            .lock_state()
            .transfers
            .get(transfer_id)
            .is_some_and(|t| t.cancelled);
        if cancelled {
            Err(CoreError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Runs a download that pause and cancel can interrupt.
    ///
    /// Interrupting drops the download future, which stops network traffic. Resuming starts a
    /// new one; the data plane keeps verified blocks, so only the missing part is fetched.
    pub(super) async fn run_interruptible<Fut>(
        &self,
        transfer_id: &str,
        mut start: impl FnMut() -> Fut + Send,
    ) -> Result<FetchResult, CoreError>
    where
        Fut: Future<Output = Result<FetchResult, CoreError>> + Send,
    {
        loop {
            self.wait_if_paused(transfer_id).await?;
            let interrupted = async {
                if !self
                    .wait_for_transfer(transfer_id, |t| t.cancelled || t.paused)
                    .await
                {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                biased;
                () = interrupted => {}
                result = start() => return result,
            }
        }
    }

    /// Records the bytes a running download holds and tells listeners. Reports that arrive
    /// after a pause, cancel or completion are dropped.
    pub(super) fn report_progress(&self, transfer_id: &str, bytes: u64) {
        let now_ms = self.clock.now_unix().saturating_mul(1000);
        let (bytes_transferred, total_bytes) = {
            let mut guard = self.lock_state();
            let Some(entry) = guard.transfers.get_mut(transfer_id) else {
                return;
            };
            if entry.state != TransferLifecycle::Active {
                return;
            }
            // Protocol overhead can push the raw count past the payload size.
            entry.bytes_transferred = entry.bytes_transferred.max(bytes.min(entry.total_bytes));
            entry
                .estimator
                .record(entry.bytes_transferred, entry.total_bytes, now_ms);
            (entry.bytes_transferred, entry.total_bytes)
        };
        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.to_owned(),
            state: OfferState::Transferring.label(),
            bytes_transferred,
            total_bytes,
        });
    }

    /// Transitions an active transfer into `Verifying`, refusing if it was already cancelled or terminated.
    pub(super) fn enter_verifying(
        &self,
        transfer_id: &str,
        bytes_transferred: u64,
    ) -> Result<(), CoreError> {
        let now_ms = self.clock.now_unix().saturating_mul(1000);
        let mut guard = self.lock_state();
        if let Some(entry) = guard.transfers.get_mut(transfer_id) {
            if entry.cancelled || entry.state == TransferLifecycle::Cancelled {
                return Err(CoreError::Cancelled);
            }
            if entry.state.is_terminal() {
                return Err(CoreError::InvalidStateTransition {
                    offer_id: transfer_id.to_owned(),
                    from: entry.state.label(),
                    to: TransferLifecycle::Verifying.label(),
                });
            }
            entry.paused = false;
            entry.state = TransferLifecycle::Verifying;
            entry.bytes_transferred = bytes_transferred;
            entry
                .estimator
                .record(bytes_transferred, entry.total_bytes, now_ms);
        }
        Ok(())
    }

    /// Commits a verified transfer to `Completed`, refusing to overwrite a cancelled/terminal transfer.
    pub(super) fn commit_transfer(&self, transfer_id: &str, bytes_received: u64) {
        let now_ms = self.clock.now_unix().saturating_mul(1000);
        let mut guard = self.lock_state();
        if let Some(entry) = guard.transfers.get_mut(transfer_id) {
            if entry.cancelled || entry.state.is_terminal() {
                return;
            }
            entry.paused = false;
            entry.state = TransferLifecycle::Completed;
            entry.bytes_transferred = bytes_received;
            entry
                .estimator
                .record(bytes_received, entry.total_bytes, now_ms);
        }
    }

    pub(super) fn fail_transfer_state(&self, transfer_id: &str) {
        let mut guard = self.lock_state();
        if let Some(entry) = guard.transfers.get_mut(transfer_id)
            && !entry.state.is_terminal()
        {
            entry.state = TransferLifecycle::Failed;
            entry.notify.notify_waiters();
        }
    }

    pub(super) fn append_history_if_store(
        &self,
        record: &HistoryRecord,
        fatal_on_err: bool,
    ) -> Result<(), CoreError> {
        let Some(store) = &self.store else {
            return Ok(());
        };
        let now = self.clock.now_unix();
        match store.append_history(record, now) {
            Err(err) if fatal_on_err => Err(CoreError::Storage(err)),
            Ok(()) | Err(_) => Ok(()),
        }
    }
}
