//! Inbound offer lifecycle and control-plane wire message handling.

use arc_storage::PersistedPendingOffer;

use super::*;
use crate::state::OfferDirection;

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Processes an incoming offer from `from`, validating, sanitizing, deduplicating,
    /// and bounding the pending queue to [`crate::state::MAX_PENDING_OFFERS`].
    pub fn receive_offer(
        &self,
        from: EndpointId,
        summary: OfferSummary,
    ) -> Result<OfferAction, CoreError> {
        summary.validate()?;
        let now = self.clock.now_unix();
        let offer_id = summary.offer_id;

        let sanitized_names: Vec<String> = summary
            .top_names
            .iter()
            .map(|n| sanitize_display(n, DISPLAY_WIDTH_CAP))
            .collect();
        let sanitized_note = summary
            .note
            .as_deref()
            .map(|n| sanitize_display(n, DISPLAY_WIDTH_CAP));
        let file_count = summary.file_count;
        let total_bytes = summary.total_bytes;
        let expires_at_unix = summary.expires_at_unix;

        let outcome = {
            let mut guard = self.lock_state();
            guard.offers.insert_inbound(from, summary, now)?
        };

        match outcome {
            InboundInsertOutcome::Inserted { evicted } => {
                self.persist_pending_offer(from, &offer_id, now);
                if let Some(evicted_id) = evicted {
                    self.forget_pending_offer(&evicted_id);
                    self.events.emit(CoreEvent::OfferStateChanged {
                        offer_id: evicted_id,
                        state: OfferState::Expired.label(),
                        reason: Some("evicted due to pending offer cap".to_owned()),
                    });
                }
                self.events.emit(CoreEvent::OfferReceived {
                    offer_id,
                    from,
                    file_count,
                    total_bytes,
                    top_names: sanitized_names,
                    note: sanitized_note,
                    expires_at_unix,
                });
                Ok(OfferAction::Pending(offer_id))
            }
            InboundInsertOutcome::Duplicate | InboundInsertOutcome::DeclinedCooldown => {
                Ok(OfferAction::IgnoredDuplicate)
            }
        }
    }

    /// Reloads inbound offers saved by a previous run, dropping the expired ones.
    ///
    /// Offers that were accepted but never finished come back as pending, so accepting them
    /// again continues the download from the blocks already stored.
    pub fn restore_pending_offers(&self) -> Result<usize, CoreError> {
        let Some(store) = &self.store else {
            return Ok(0);
        };
        let now = self.clock.now_unix();
        let mut restored = 0usize;
        for saved in store.list_pending_offers()? {
            let summary = OfferSummary {
                offer_id: saved.offer_id,
                root_hash: saved.root_hash,
                file_count: saved.file_count,
                total_bytes: saved.total_bytes,
                top_names: saved.top_names,
                note: saved.note,
                expires_at_unix: saved.expires_at_unix,
            };
            let inserted =
                self.lock_state()
                    .offers
                    .insert_inbound(saved.from_endpoint, summary, now);
            if matches!(inserted, Ok(InboundInsertOutcome::Inserted { .. })) {
                restored = restored.saturating_add(1);
            } else {
                self.forget_pending_offer(&saved.offer_id);
            }
        }
        Ok(restored)
    }

    fn persist_pending_offer(&self, from: EndpointId, offer_id: &OfferId, now: u64) {
        let Some(store) = &self.store else {
            return;
        };
        let Some(record) = self.get_offer(offer_id) else {
            return;
        };
        let summary = record.summary;
        // Persistence is best effort: the offer stays usable in memory if the write fails.
        let _ = store.upsert_pending_offer(&PersistedPendingOffer {
            offer_id: summary.offer_id,
            from_endpoint: from,
            from_identity: None,
            root_hash: summary.root_hash,
            file_count: summary.file_count,
            total_bytes: summary.total_bytes,
            top_names: summary.top_names,
            note: summary.note,
            state: record.state.label().to_owned(),
            created_at_unix: now,
            expires_at_unix: summary.expires_at_unix,
        });
    }

    pub(super) fn forget_pending_offer(&self, offer_id: &OfferId) {
        if let Some(store) = &self.store {
            let _ = store.remove_pending_offer(offer_id);
        }
    }

    /// Accepts a pending inbound offer, sends the acceptance reply, and downloads + verifies payload.
    ///
    /// Attaches concurrent duplicate requests for the same `offer_id` while in flight (`D09`).
    pub async fn accept_offer(
        &self,
        offer_id: OfferId,
        selection: Option<Vec<usize>>,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let transfer_id = encode_hex(&offer_id);
        let existing_rx = {
            let guard = self.lock_state();
            guard.in_flight.get(&transfer_id).cloned()
        };
        if let Some(rx) = existing_rx {
            return await_in_flight(rx).await;
        }

        let record = self.transition_offer(
            &offer_id,
            OfferState::Accepted {
                selection: selection.clone(),
            },
        )?;
        let peer = record.peer;

        let result = self
            .run_accepted_offer(offer_id, transfer_id, record, selection, out_dir)
            .await;
        self.report_to_sender(peer, offer_id, &result).await;
        result
    }

    async fn run_accepted_offer(
        &self,
        offer_id: OfferId,
        transfer_id: String,
        record: OfferRecord,
        selection: Option<Vec<usize>>,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        self.fs.create_dir_all(out_dir)?;
        let available = self.fs.available_space(out_dir)?;
        if available < record.summary.total_bytes {
            self.fail_offer(
                &offer_id,
                &format!(
                    "insufficient space: need {}, have {}",
                    record.summary.total_bytes, available
                ),
            );
            return Err(CoreError::InsufficientSpace {
                required: record.summary.total_bytes,
                available,
            });
        }

        let now = self.clock.now_unix();
        let guard_handle = {
            let mut guard = self.lock_state();
            let (tx, rx) = watch::channel(None);
            guard.in_flight.insert(transfer_id.clone(), rx);
            guard.transfers.insert(
                transfer_id.clone(),
                TrackedTransfer::new(transfer_id.clone(), record.summary.total_bytes, now),
            );
            InFlightGuard {
                state: &self.state,
                transfer_id: transfer_id.clone(),
                tx: Some(tx),
                completed: false,
            }
        };

        let result = self
            .execute_offer_fetch(offer_id, transfer_id, record, selection, out_dir)
            .await;

        let outcome = match &result {
            Ok(ok) => InFlightOutcome::Ok(ok.clone()),
            Err(err) => InFlightOutcome::Err(InFlightError::from_core(err)),
        };
        guard_handle.finish(outcome);
        result
    }

    pub(super) async fn execute_offer_fetch(
        &self,
        offer_id: OfferId,
        transfer_id: String,
        record: OfferRecord,
        selection: Option<Vec<usize>>,
        out_dir: &Path,
    ) -> Result<GetOutcome, CoreError> {
        let file_name = record.summary.top_names.first().map_or_else(
            || "offer".to_owned(),
            |n| sanitize_display(n, DISPLAY_WIDTH_CAP),
        );
        let dest_rel = sanitize_rel_path(&file_name)
            .unwrap_or_else(|_| PathBuf::from(sanitize_component(&file_name)));
        let meta = FetchMeta {
            transfer_id: transfer_id.clone(),
            expected_hash: record.summary.root_hash,
            expected_bytes: record.summary.total_bytes,
            peer_hex: format!("recv:{}", encode_hex(&record.peer)),
            file_name,
            intended_dest: out_dir.join(&dest_rel),
            rel_path: dest_rel,
        };

        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: "accepted",
            reason: None,
        });

        if let Err(err) = self
            .transport
            .accept_offer(record.peer, offer_id, selection.clone())
            .await
        {
            self.fail_offer(&offer_id, &err.to_string());
            self.fail_transfer_state(&transfer_id);
            return Err(err);
        }

        self.transition_offer(&offer_id, OfferState::Transferring)?;
        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.clone(),
            state: OfferState::Transferring.label(),
            bytes_transferred: 0,
            total_bytes: meta.expected_bytes,
        });

        let report = |bytes| self.report_progress(&meta.transfer_id, bytes);
        let fetch = || {
            self.data_plane.fetch_offer(
                record.peer,
                record.summary.clone(),
                selection.clone(),
                out_dir.to_path_buf(),
                &report,
            )
        };
        let fetched = match self.run_interruptible(&meta.transfer_id, fetch).await {
            Ok(res) => res,
            Err(CoreError::Cancelled) => {
                self.record_cancelled_history(&meta, Some(offer_id));
                return Err(CoreError::Cancelled);
            }
            Err(err) => {
                let reason = sanitize_display(&err.to_string(), DISPLAY_WIDTH_CAP);
                self.fail_offer(&offer_id, &reason);
                self.fail_transfer_state(&transfer_id);
                self.record_failed_history(&meta, reason.clone());
                self.events.emit(CoreEvent::TransferFailed {
                    transfer_id,
                    reason,
                });
                return Err(err);
            }
        };

        self.finalize_fetched_transfer(&meta, fetched, false, false, Some(offer_id))
    }

    /// Tells the sender how an accepted offer ended. Best effort: the local result stands
    /// even if the sender has gone offline.
    async fn report_to_sender(
        &self,
        peer: EndpointId,
        offer_id: OfferId,
        result: &Result<GetOutcome, CoreError>,
    ) {
        let message = match result {
            Ok(_) => WireMessage::OfferReply {
                offer_id,
                kind: OfferReplyKind::Completed,
            },
            Err(CoreError::Cancelled) => WireMessage::Cancel { offer_id },
            Err(err) => WireMessage::OfferReply {
                offer_id,
                kind: OfferReplyKind::Failed {
                    reason: sanitize_note(&err.to_string()),
                },
            },
        };
        let _ = self.transport.send_wire(peer, message, false).await;
    }

    /// Declines a pending inbound offer and notifies the sender.
    pub async fn decline_offer(&self, offer_id: OfferId, reason: &str) -> Result<(), CoreError> {
        let safe_reason = sanitize_note(reason);
        let record = self.transition_offer(
            &offer_id,
            OfferState::Declined {
                reason: safe_reason.clone(),
            },
        )?;

        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: "declined",
            reason: Some(safe_reason.clone()),
        });

        self.transport
            .send_wire(
                record.peer,
                WireMessage::OfferReply {
                    offer_id,
                    kind: OfferReplyKind::Decline {
                        reason: safe_reason,
                    },
                },
                false,
            )
            .await
    }

    /// Cancels an active offer and sends a [`WireMessage::Cancel`] to the peer.
    pub async fn cancel_offer(&self, offer_id: OfferId) -> Result<(), CoreError> {
        let now = self.clock.now_unix();
        let transfer_id = encode_hex(&offer_id);
        let never_delivered = matches!(self.offer_state(&offer_id), Some(OfferState::Queued));
        let record = {
            let mut guard = self.lock_state();
            let rec = guard
                .offers
                .transition(&offer_id, OfferState::Cancelled, now)?;
            if let Some(entry) = guard.transfers.get_mut(&transfer_id) {
                entry.mark_cancelled();
            }
            rec
        };

        self.forget_pending_offer(&offer_id);
        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: OfferState::Cancelled.label(),
            reason: None,
        });

        let sent = self
            .transport
            .send_wire(record.peer, WireMessage::Cancel { offer_id }, false)
            .await;
        // A peer that never received the offer does not need to hear about the cancellation.
        if never_delivered { Ok(()) } else { sent }
    }

    /// Processes an incoming control-plane [`WireMessage`] from `from`.
    pub fn handle_wire_message(&self, from: EndpointId, msg: WireMessage) -> Result<(), CoreError> {
        msg.validate()?;
        let now = self.clock.now_unix();

        match msg {
            WireMessage::Hello { version, .. } => {
                check_protocol_version(version)?;
                Ok(())
            }
            WireMessage::Offer(summary) => {
                let _ = self.receive_offer(from, summary)?;
                Ok(())
            }
            WireMessage::OfferReply { offer_id, kind } => {
                self.apply_offer_reply(from, offer_id, kind)
            }
            WireMessage::Cancel { offer_id } => self.apply_peer_cancel(from, offer_id, now),
            WireMessage::PairInit { .. }
            | WireMessage::PairResponse { .. }
            | WireMessage::PairConfirm { .. }
            | WireMessage::PairReject { .. } => Ok(()),
        }
    }

    /// Applies the receiver's answer to an offer this node sent.
    fn apply_offer_reply(
        &self,
        from: EndpointId,
        offer_id: OfferId,
        kind: OfferReplyKind,
    ) -> Result<(), CoreError> {
        let now = self.clock.now_unix();
        let record = {
            let mut guard = self.lock_state();
            let known = guard
                .offers
                .get(&offer_id)
                .filter(|r| r.peer == from && r.direction == OfferDirection::Outbound)
                .map(|r| r.state.clone());
            let Some(state) = known else {
                return Err(CoreError::OfferNotFound {
                    offer_id: encode_hex(&offer_id),
                });
            };
            if matches!(kind, OfferReplyKind::Defer) {
                return Ok(());
            }
            // A reply can overtake our own bookkeeping for the send that triggered it.
            if matches!(state, OfferState::Queued) {
                let _ = guard
                    .offers
                    .transition(&offer_id, OfferState::Delivered, now);
            }
            let _ = guard.offers.transition(&offer_id, OfferState::Pending, now);

            let next = match kind {
                OfferReplyKind::Accept { selection } => OfferState::Accepted { selection },
                OfferReplyKind::Decline { reason } => OfferState::Declined {
                    reason: sanitize_display(&reason, DISPLAY_WIDTH_CAP),
                },
                OfferReplyKind::Failed { reason } => OfferState::Failed {
                    reason: sanitize_display(&reason, DISPLAY_WIDTH_CAP),
                },
                OfferReplyKind::Completed => {
                    // Walk through the steps even if the `Accept` reply never reached us.
                    for step in [
                        OfferState::Accepted { selection: None },
                        OfferState::Transferring,
                        OfferState::Verifying,
                    ] {
                        let _ = guard.offers.transition(&offer_id, step, now);
                    }
                    OfferState::Complete
                }
                OfferReplyKind::Defer => return Ok(()),
            };
            guard.offers.transition(&offer_id, next, now)?
        };

        let reason = match &record.state {
            OfferState::Declined { reason } | OfferState::Failed { reason } => Some(reason.clone()),
            _ => None,
        };
        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: record.state.label(),
            reason: reason.clone(),
        });
        self.settle_outbound_transfer(&record, reason);
        Ok(())
    }

    fn apply_peer_cancel(
        &self,
        from: EndpointId,
        offer_id: OfferId,
        now: u64,
    ) -> Result<(), CoreError> {
        let record = {
            let mut guard = self.lock_state();
            if guard.offers.get(&offer_id).is_none_or(|r| r.peer != from) {
                return Err(CoreError::OfferNotFound {
                    offer_id: encode_hex(&offer_id),
                });
            }
            let record = guard
                .offers
                .transition(&offer_id, OfferState::Cancelled, now)?;
            if let Some(entry) = guard.transfers.get_mut(&encode_hex(&offer_id)) {
                entry.mark_cancelled();
            }
            record
        };
        self.forget_pending_offer(&offer_id);
        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: OfferState::Cancelled.label(),
            reason: Some("cancelled by peer".to_owned()),
        });
        if record.direction == OfferDirection::Outbound {
            self.record_outbound_history(&record, HistoryStatus::Cancelled, None);
            self.events.emit(CoreEvent::TransferFailed {
                transfer_id: encode_hex(&offer_id),
                reason: "cancelled by peer".to_owned(),
            });
        }
        Ok(())
    }

    /// Moves the sender's tracked transfer to match a reply and records finished sends.
    fn settle_outbound_transfer(&self, record: &OfferRecord, reason: Option<String>) {
        let transfer_id = encode_hex(&record.summary.offer_id);
        let (lifecycle, status) = match record.state {
            OfferState::Complete => (TransferLifecycle::Completed, Some(HistoryStatus::Completed)),
            OfferState::Declined { .. } | OfferState::Failed { .. } => {
                (TransferLifecycle::Failed, Some(HistoryStatus::Failed))
            }
            _ => (TransferLifecycle::Active, None),
        };
        {
            let mut guard = self.lock_state();
            if let Some(entry) = guard.transfers.get_mut(&transfer_id)
                && !entry.state.is_terminal()
            {
                entry.state = lifecycle;
                if lifecycle == TransferLifecycle::Completed {
                    entry.bytes_transferred = entry.total_bytes;
                }
                entry.notify.notify_waiters();
            }
        }
        let Some(status) = status else {
            return;
        };
        self.record_outbound_history(record, status, reason.clone());
        self.events.emit(if status == HistoryStatus::Completed {
            CoreEvent::TransferComplete {
                transfer_id,
                files_received: record.summary.file_count,
                bytes_received: record.summary.total_bytes,
            }
        } else {
            CoreEvent::TransferFailed {
                transfer_id,
                reason: reason.unwrap_or_else(|| "transfer failed".to_owned()),
            }
        });
    }

    fn record_outbound_history(
        &self,
        record: &OfferRecord,
        status: HistoryStatus,
        error_reason: Option<String>,
    ) {
        let transfer_id = encode_hex(&record.summary.offer_id);
        let source = self
            .lock_state()
            .transfers
            .get(&transfer_id)
            .and_then(|t| t.source_path.clone());
        let history = HistoryRecord {
            transfer_id,
            peer_id: format!("send:{}", encode_hex(&record.peer)),
            file_name: record
                .summary
                .top_names
                .first()
                .map_or_else(|| "share".to_owned(), Clone::clone),
            dest_path: source.unwrap_or_default(),
            total_bytes: record.summary.total_bytes,
            root_hash: record.summary.root_hash,
            status,
            completed_at_unix: self.clock.now_unix(),
            error_reason,
            files: Vec::new(),
        };
        let _ = self.append_history_if_store(&history, false);
    }
}
