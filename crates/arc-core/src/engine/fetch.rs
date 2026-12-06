//! Ticket-based fetch flow with in-flight deduplication and finalization.

use super::{
    ArcEngine, Clock, CoreError, CoreEvent, DISPLAY_WIDTH_CAP, DataPlane, EventSink, FetchMeta,
    FetchResult, Fs, GetOutcome, HistoryFile, HistoryStatus, InFlightError, InFlightGuard,
    InFlightOutcome, OfferId, OfferState, Path, PathBuf, Ticket, TrackedTransfer, Transport,
    await_in_flight, encode_hex, sanitize_display, sanitize_rel_path, watch,
};

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Decodes a share [`Ticket`], attaches to an active duplicate transfer if one is in flight (`D09`),
    /// verifies disk space & expiry, fetches via [`DataPlane`], and validates the resulting hash and byte count.
    pub async fn get_by_ticket(
        &self,
        encoded_ticket: &str,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let now = self.clock.now_unix();
        let ticket = Ticket::decode(encoded_ticket, now)?;

        // Reject unsafe traversal names inside untrusted tickets (`C01`).
        let safe_rel = sanitize_rel_path(&ticket.file_name)?;
        let transfer_id = encode_hex(&ticket.root_hash[..16]);

        let existing_rx = {
            let guard = self.lock_state();
            guard.in_flight.get(&transfer_id).cloned()
        };
        if let Some(rx) = existing_rx {
            return await_in_flight(rx).await;
        }

        self.fs.create_dir_all(out_dir)?;
        let available = self.fs.available_space(out_dir)?;
        if available < ticket.total_bytes {
            return Err(CoreError::InsufficientSpace {
                required: ticket.total_bytes,
                available,
            });
        }

        let guard_or_rx: Result<InFlightGuard<'_>, watch::Receiver<Option<InFlightOutcome>>> = {
            let mut guard = self.lock_state();
            if let Some(rx) = guard.in_flight.get(&transfer_id).cloned() {
                Err(rx)
            } else {
                let (tx, rx) = watch::channel(None);
                guard.in_flight.insert(transfer_id.clone(), rx);
                guard.transfers.insert(
                    transfer_id.clone(),
                    TrackedTransfer::new(transfer_id.clone(), ticket.total_bytes, now),
                );
                Ok(InFlightGuard {
                    state: &self.state,
                    transfer_id: transfer_id.clone(),
                    tx: Some(tx),
                    completed: false,
                })
            }
        };
        let guard_handle = match guard_or_rx {
            Ok(g) => g,
            Err(rx) => return await_in_flight(rx).await,
        };

        self.persist_resume(&transfer_id, &ticket, encoded_ticket, &safe_rel, out_dir);
        let resume_id = transfer_id.clone();
        let result = self
            .execute_ticket_fetch(transfer_id, ticket, safe_rel, out_dir)
            .await;
        self.drop_resume(&resume_id);

        let outcome = match &result {
            Ok(ok) => InFlightOutcome::Ok(ok.clone()),
            Err(err) => InFlightOutcome::Err(InFlightError::from_core(err)),
        };
        guard_handle.finish(outcome);
        result
    }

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
        // The files are already on disk here, so a late pause or cancel no longer applies.
        self.enter_verifying(&meta.transfer_id, fetched.bytes_received);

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

    pub(super) async fn execute_ticket_fetch(
        &self,
        transfer_id: String,
        ticket: Ticket,
        safe_rel: PathBuf,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let meta = FetchMeta {
            transfer_id: transfer_id.clone(),
            expected_hash: ticket.root_hash,
            expected_bytes: ticket.total_bytes,
            peer_hex: encode_hex(&ticket.endpoint_id),
            file_name: sanitize_display(&ticket.file_name, DISPLAY_WIDTH_CAP),
            intended_dest: out_dir.join(&safe_rel),
            rel_path: safe_rel,
        };

        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.clone(),
            state: OfferState::Transferring.label(),
            bytes_transferred: 0,
            total_bytes: meta.expected_bytes,
        });

        let report = |bytes| self.report_progress(&transfer_id, bytes);
        let fetch = || {
            self.data_plane
                .fetch_by_ticket(ticket.clone(), out_dir.to_path_buf(), &report)
        };
        let fetched = match self.run_interruptible(&transfer_id, fetch).await {
            Ok(res) => res,
            Err(CoreError::Cancelled) => {
                self.record_cancelled_history(&meta, None);
                return Err(CoreError::Cancelled);
            }
            Err(err) => {
                let reason = sanitize_display(&err.to_string(), DISPLAY_WIDTH_CAP);
                self.fail_transfer_state(&transfer_id);
                self.record_failed_history(&meta, reason.clone());
                self.events.emit(CoreEvent::TransferFailed {
                    transfer_id,
                    reason,
                });
                return Err(err);
            }
        };

        self.finalize_fetched_transfer(&meta, fetched, true, true, None)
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
