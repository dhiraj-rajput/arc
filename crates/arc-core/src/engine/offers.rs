//! Inbound offer lifecycle and control-plane wire message handling.

use super::*;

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
                if let Some(evicted_id) = evicted {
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

        let fetched = match self
            .data_plane
            .fetch_offer(
                record.peer,
                record.summary.clone(),
                selection,
                out_dir.to_path_buf(),
            )
            .await
        {
            Ok(res) => res,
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
            .await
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
        let record = {
            let mut guard = self.lock_state();
            let rec = guard
                .offers
                .transition(&offer_id, OfferState::Cancelled, now)?;
            if let Some(entry) = guard.transfers.get_mut(&transfer_id)
                && !entry.state.is_terminal()
            {
                entry.cancelled = true;
                entry.paused = false;
                entry.state = TransferLifecycle::Cancelled;
                entry.notify.notify_waiters();
            }
            rec
        };

        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id,
            state: OfferState::Cancelled.label(),
            reason: None,
        });

        self.transport
            .send_wire(record.peer, WireMessage::Cancel { offer_id }, false)
            .await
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
                let mut guard = self.lock_state();
                // Ensure outbound offer is in Pending before applying Accept/Decline.
                if let Some(rec) = guard.offers.get(&offer_id)
                    && matches!(rec.state, OfferState::Delivered)
                {
                    let _ = guard.offers.transition(&offer_id, OfferState::Pending, now);
                }

                match kind {
                    OfferReplyKind::Accept { selection } => {
                        let _ = guard.offers.transition(
                            &offer_id,
                            OfferState::Accepted { selection },
                            now,
                        )?;
                        drop(guard);
                        self.events.emit(CoreEvent::OfferStateChanged {
                            offer_id,
                            state: "accepted",
                            reason: None,
                        });
                    }
                    OfferReplyKind::Decline { reason } => {
                        let safe_reason = sanitize_display(&reason, DISPLAY_WIDTH_CAP);
                        let _ = guard.offers.transition(
                            &offer_id,
                            OfferState::Declined {
                                reason: safe_reason.clone(),
                            },
                            now,
                        )?;
                        drop(guard);
                        self.events.emit(CoreEvent::OfferStateChanged {
                            offer_id,
                            state: "declined",
                            reason: Some(safe_reason),
                        });
                    }
                    OfferReplyKind::Defer => {
                        if guard.offers.get(&offer_id).is_none() {
                            return Err(CoreError::OfferNotFound {
                                offer_id: encode_hex(&offer_id),
                            });
                        }
                    }
                }
                Ok(())
            }
            WireMessage::Cancel { offer_id } => {
                let transfer_id = encode_hex(&offer_id);
                let mut guard = self.lock_state();
                let _ = guard
                    .offers
                    .transition(&offer_id, OfferState::Cancelled, now)?;
                if let Some(entry) = guard.transfers.get_mut(&transfer_id)
                    && !entry.state.is_terminal()
                {
                    entry.cancelled = true;
                    entry.paused = false;
                    entry.state = TransferLifecycle::Cancelled;
                    entry.notify.notify_waiters();
                }
                drop(guard);
                self.events.emit(CoreEvent::OfferStateChanged {
                    offer_id,
                    state: OfferState::Cancelled.label(),
                    reason: Some("cancelled by sender".to_owned()),
                });
                Ok(())
            }
            WireMessage::PairInit { .. }
            | WireMessage::PairResponse { .. }
            | WireMessage::PairConfirm { .. }
            | WireMessage::PairReject { .. } => Ok(()),
        }
    }
}
