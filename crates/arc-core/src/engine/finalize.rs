//! Post-fetch verification, history recording, and atomic transfer finalization.

use std::path::PathBuf;

use arc_storage::{HistoryFile, HistoryStatus};

use super::in_flight::FetchMeta;
use super::{
    ArcEngine, Clock, CoreError, CoreEvent, DataPlane, EventSink, FetchResult, Fs, GetOutcome,
    OfferId, OfferState, Transport, encode_hex,
};

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    pub(super) fn record_cancelled_history(&self, meta: &FetchMeta, offer_id: Option<OfferId>) {
        if let Some(oid) = offer_id {
            let _ = self.transition_offer(&oid, OfferState::Cancelled);
        }
        let rec = meta.history_record(
            meta.intended_dest.clone(),
            meta.expected_bytes,
            meta.expected_hash,
            HistoryStatus::Cancelled,
            self.clock.now_unix(),
            Some("transfer cancelled".to_owned()),
        );
        let _ = self.append_history_if_store(&rec, false);
    }

    pub(super) fn record_failed_history(&self, meta: &FetchMeta, reason: String) {
        let rec = meta.history_record(
            meta.intended_dest.clone(),
            meta.expected_bytes,
            meta.expected_hash,
            HistoryStatus::Failed,
            self.clock.now_unix(),
            Some(reason),
        );
        let _ = self.append_history_if_store(&rec, false);
    }

    pub(super) fn verify_fetched_payload(
        &self,
        meta: &FetchMeta,
        fetched: &FetchResult,
        check_size: bool,
        offer_id: Option<OfferId>,
    ) -> Result<(), CoreError> {
        if fetched.root_hash != meta.expected_hash {
            let expected = encode_hex(&meta.expected_hash);
            let actual = encode_hex(&fetched.root_hash);
            if let Some(oid) = offer_id {
                self.fail_offer(&oid, "BLAKE3 root hash mismatch");
            } else {
                self.events.emit(CoreEvent::TransferFailed {
                    transfer_id: meta.transfer_id.clone(),
                    reason: "BLAKE3 root hash mismatch".to_owned(),
                });
            }
            self.fail_transfer_state(&meta.transfer_id);
            self.record_failed_history(meta, "BLAKE3 root hash mismatch".to_owned());
            return Err(CoreError::IntegrityMismatch { expected, actual });
        }

        if check_size && fetched.bytes_received != meta.expected_bytes {
            if let Some(oid) = offer_id {
                self.fail_offer(&oid, "received byte size mismatch");
            }
            self.fail_transfer_state(&meta.transfer_id);
            self.record_failed_history(meta, "received byte size mismatch".to_owned());
            self.events.emit(CoreEvent::TransferFailed {
                transfer_id: meta.transfer_id.clone(),
                reason: "received byte size mismatch".to_owned(),
            });
            return Err(CoreError::SizeMismatch {
                expected: meta.expected_bytes,
                actual: fetched.bytes_received,
            });
        }

        Ok(())
    }

    pub(super) fn finalize_fetched_transfer(
        &self,
        meta: &FetchMeta,
        fetched: FetchResult,
        check_size: bool,
        emit_verify_progress: bool,
        offer_id: Option<OfferId>,
    ) -> Result<GetOutcome, CoreError> {
        // Respect cancellations that raced with the final fetch bytes.
        if let Err(err) = self.enter_verifying(&meta.transfer_id, fetched.bytes_received) {
            if matches!(err, CoreError::Cancelled) {
                self.record_cancelled_history(meta, offer_id);
            }
            return Err(err);
        }

        if let Some(oid) = offer_id {
            self.transition_offer(&oid, OfferState::Verifying)?;
        }
        if emit_verify_progress {
            self.events.emit(CoreEvent::TransferProgress {
                transfer_id: meta.transfer_id.clone(),
                state: OfferState::Verifying.label(),
                bytes_transferred: fetched.bytes_received,
                total_bytes: meta.expected_bytes,
            });
        }

        self.verify_fetched_payload(meta, &fetched, check_size, offer_id)?;

        self.commit_transfer(&meta.transfer_id, fetched.bytes_received);

        if let Some(oid) = offer_id {
            self.transition_offer(&oid, OfferState::Complete)?;
        }

        let published_dest =
            published_root(&fetched.files).unwrap_or_else(|| fetched.out_dir.join(&meta.rel_path));
        let mut completed_rec = meta.history_record(
            published_dest,
            fetched.bytes_received,
            fetched.root_hash,
            HistoryStatus::Completed,
            self.clock.now_unix(),
            None,
        );
        completed_rec.files = fetched.files;
        self.append_history_if_store(&completed_rec, true)?;

        self.events.emit(CoreEvent::TransferComplete {
            transfer_id: meta.transfer_id.clone(),
            files_received: fetched.files_received,
            bytes_received: fetched.bytes_received,
        });

        Ok(GetOutcome {
            transfer_id: meta.transfer_id.clone(),
            out_dir: fetched.out_dir,
            files_received: fetched.files_received,
            bytes_received: fetched.bytes_received,
        })
    }
}

/// The single published file, or the deepest directory shared by all published files.
fn published_root(files: &[HistoryFile]) -> Option<PathBuf> {
    let (first, rest) = files.split_first()?;
    if rest.is_empty() {
        return Some(first.path.clone());
    }
    let mut common = first.path.parent()?.to_path_buf();
    while !rest.iter().all(|f| f.path.starts_with(&common)) {
        if !common.pop() {
            return None;
        }
    }
    Some(common)
}
