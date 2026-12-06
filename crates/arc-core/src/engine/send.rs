//! Sender-side flows: scanning, ticket creation and peer offers.

use super::*;

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Scans `paths`, stages them on `DataPlane`, and either generates a share [`Ticket`]
    /// (`to == None`) or delivers a [`WireMessage::Offer`] to `peer` (`to == Some(peer)`).
    pub async fn send(
        &self,
        paths: &[PathBuf],
        to: Option<EndpointId>,
        note: Option<&str>,
        lan_only: bool,
    ) -> Result<SendOutcome, CoreError> {
        if paths.is_empty() {
            return Err(CoreError::EmptyPaths);
        }

        let single_source = if paths.len() == 1 {
            paths
                .first()
                .and_then(|p| snapshot_file(p).ok().map(|fp| (p.clone(), fp)))
        } else {
            None
        };

        let mut scanned: Vec<ScannedFile> = Vec::new();
        for p in paths {
            let mut entries = self.fs.scan_path(p)?;
            keep_folder_name(p, &mut entries);
            scanned.append(&mut entries);
        }
        if !scanned.iter().any(|entry| !entry.is_dir) {
            return Err(CoreError::Safety(arc_safety::SafetyError::EmptySelection));
        }

        let top_names: Vec<String> = scanned
            .iter()
            .filter(|e| !e.is_dir)
            .take(MAX_TOP_NAMES)
            .map(|e| {
                let shown = e.rel_path.to_string_lossy().replace('\\', "/");
                sanitize_display(&shown, DISPLAY_WIDTH_CAP)
            })
            .collect();
        let sanitized_note = note.map(sanitize_note);

        let share = self.data_plane.send_file(scanned, lan_only).await?;
        let now = self.clock.now_unix();
        let expires_at_unix = now.saturating_add(DEFAULT_OFFER_TTL_SECS);

        if let Some(peer) = to {
            self.send_peer_offer(
                peer,
                share,
                top_names,
                sanitized_note,
                now,
                expires_at_unix,
                lan_only,
                single_source,
            )
            .await
        } else {
            self.create_share_ticket(&share, expires_at_unix, single_source)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_peer_offer(
        &self,
        peer: EndpointId,
        share: crate::traits::PreparedShare,
        top_names: Vec<String>,
        note: Option<String>,
        now: u64,
        expires_at_unix: u64,
        lan_only: bool,
        single_source: Option<(PathBuf, FileFingerprint)>,
    ) -> Result<SendOutcome, CoreError> {
        let (id, summary) = {
            let mut guard = self.lock_state();
            let id = guard.alloc_offer_id(now, &share.root_hash);
            let summary = OfferSummary {
                offer_id: id,
                root_hash: share.root_hash,
                file_count: share.file_count,
                total_bytes: share.total_bytes,
                top_names,
                note,
                expires_at_unix,
            };
            summary.validate()?;
            guard.offers.insert_outbound(peer, summary.clone(), now)?;
            guard.offers.transition(&id, OfferState::Queued, now)?;

            let transfer_id = encode_hex(&id);
            let mut tracked = TrackedTransfer::new(transfer_id, share.total_bytes, now);
            tracked.state = TransferLifecycle::Queued;
            if let Some((src_path, fp)) = single_source {
                tracked.source_path = Some(src_path);
                tracked.source_fingerprint = Some(fp);
            }
            guard.transfers.insert(tracked.transfer_id.clone(), tracked);
            (id, summary)
        };

        let transfer_id = encode_hex(&id);
        self.events.emit(CoreEvent::OfferStateChanged {
            offer_id: id,
            state: OfferState::Queued.label(),
            reason: None,
        });

        match self
            .transport
            .send_wire(peer, WireMessage::Offer(summary), lan_only)
            .await
        {
            Ok(()) => {
                let _ = self.transition_offer(&id, OfferState::Delivered);
                self.events.emit(CoreEvent::OfferStateChanged {
                    offer_id: id,
                    state: OfferState::Delivered.label(),
                    reason: None,
                });
                Ok(SendOutcome {
                    transfer_id,
                    ticket: None,
                    state: SendOutcomeState::Queued,
                })
            }
            Err(err) => {
                self.fail_offer(&id, &err.to_string());
                self.fail_transfer_state(&transfer_id);
                Err(err)
            }
        }
    }

    pub(super) fn create_share_ticket(
        &self,
        share: &crate::traits::PreparedShare,
        expires_at_unix: u64,
        single_source: Option<(PathBuf, FileFingerprint)>,
    ) -> Result<SendOutcome, CoreError> {
        let now = self.clock.now_unix();
        let safe_name = sanitize_display(&share.primary_name, DISPLAY_WIDTH_CAP);
        let ticket = Ticket {
            endpoint_id: self.transport.endpoint_id(),
            root_hash: share.root_hash,
            file_name: safe_name,
            total_bytes: share.total_bytes,
            expires_at_unix,
        };
        let encoded = ticket.encode()?;
        let transfer_id = encode_hex(&share.root_hash[..16]);

        {
            let mut guard = self.lock_state();
            let mut tracked = TrackedTransfer::new(transfer_id.clone(), share.total_bytes, now);
            tracked.state = TransferLifecycle::Queued;
            if let Some((src_path, fp)) = single_source {
                tracked.source_path = Some(src_path);
                tracked.source_fingerprint = Some(fp);
            }
            guard.transfers.insert(transfer_id.clone(), tracked);
        }

        self.events.emit(CoreEvent::TransferProgress {
            transfer_id: transfer_id.clone(),
            state: "queued",
            bytes_transferred: 0,
            total_bytes: share.total_bytes,
        });

        Ok(SendOutcome {
            transfer_id,
            ticket: Some(encoded),
            state: SendOutcomeState::Queued,
        })
    }
}

/// Scan results are relative to the scanned root. When that root is a directory, prefix its
/// name so the receiver gets the folder back instead of its loose contents.
fn keep_folder_name(root: &Path, entries: &mut [ScannedFile]) {
    if entries.iter().all(|e| e.abs_path == root) {
        return;
    }
    let Some(name) = root.file_name() else {
        return;
    };
    for entry in entries {
        entry.rel_path = Path::new(name).join(&entry.rel_path);
    }
}
