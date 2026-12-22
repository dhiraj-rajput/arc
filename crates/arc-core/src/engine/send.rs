//! Sender-side flows: scanning, ticket creation and peer offers.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use arc_proto::{MAX_TOP_NAMES, OfferSummary, Ticket, WireMessage};
use arc_safety::{FileFingerprint, ScannedFile, sanitize_display, snapshot_file};

use super::util::sanitize_note;
use super::{
    ArcEngine, Clock, CoreError, CoreEvent, DEFAULT_OFFER_TTL_SECS, DISPLAY_WIDTH_CAP, DataPlane,
    EventSink, Fs, OfferId, OfferState, SendOutcome, SendOutcomeState, TrackedTransfer,
    TransferLifecycle, Transport, encode_hex,
};
use crate::traits::{EndpointId, PreparedShare};

/// Maximum number of source files snapshotted for drift detection on multi-file sends.
const MAX_DRIFT_SNAPSHOT_FILES: usize = 1_024;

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

        let mut scanned: Vec<ScannedFile> = Vec::new();
        let mut seen_rel: HashSet<PathBuf> = HashSet::new();
        for p in paths {
            let mut entries = self.fs.scan_path(p)?;
            keep_folder_name(p, &mut entries);
            for entry in &entries {
                if !seen_rel.insert(entry.rel_path.clone()) {
                    return Err(CoreError::Safety(arc_safety::SafetyError::InvalidPath(
                        format!(
                            "duplicate relative path in selection: {}",
                            entry.rel_path.display()
                        ),
                    )));
                }
            }
            scanned.append(&mut entries);
        }
        if !scanned.iter().any(|entry| !entry.is_dir) {
            return Err(CoreError::Safety(arc_safety::SafetyError::EmptySelection));
        }

        // Snapshot regular files (not directory inodes) so resume can detect file-level drift (D13).
        let source_files: Vec<(PathBuf, FileFingerprint)> = scanned
            .iter()
            .filter(|e| !e.is_dir)
            .take(MAX_DRIFT_SNAPSHOT_FILES)
            .filter_map(|e| {
                snapshot_file(&e.abs_path)
                    .ok()
                    .map(|fp| (e.abs_path.clone(), fp))
            })
            .collect();
        let primary_source = paths.first().cloned();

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
                primary_source,
                source_files,
            )
            .await
        } else {
            self.create_share_ticket(&share, expires_at_unix, primary_source, source_files)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_peer_offer(
        &self,
        peer: EndpointId,
        share: PreparedShare,
        top_names: Vec<String>,
        note: Option<String>,
        now: u64,
        expires_at_unix: u64,
        lan_only: bool,
        primary_source: Option<PathBuf>,
        source_files: Vec<(PathBuf, FileFingerprint)>,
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
            if lan_only {
                guard.lan_only_offers.insert(id, true);
            }

            let transfer_id = encode_hex(&id);
            let mut tracked = TrackedTransfer::new(transfer_id, share.total_bytes, now);
            tracked.state = TransferLifecycle::Queued;
            tracked.outbound = true;
            tracked.file_count = share.file_count;
            tracked.root_hash = Some(share.root_hash);
            tracked.source_path = primary_source;
            tracked.source_files = source_files;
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
            .send_wire(peer, WireMessage::Offer(summary.clone()), lan_only)
            .await
        {
            Ok(()) => {
                self.mark_offer_delivered(&id);
                Ok(SendOutcome {
                    transfer_id,
                    ticket: None,
                    state: SendOutcomeState::Queued,
                })
            }
            // The offer stays queued: the caller retries it or calls `abandon_offer`.
            Err(err) => Err(CoreError::Undelivered {
                offer: Box::new(summary),
                reason: sanitize_display(&err.to_string(), DISPLAY_WIDTH_CAP),
            }),
        }
    }

    /// Tracks an offer that is about to be (re)delivered to `peer`, for example one reloaded
    /// from the outbox. Returns `false` if the offer already progressed or finished.
    pub fn queue_outbound(&self, peer: EndpointId, summary: &OfferSummary) -> bool {
        let now = self.clock.now_unix();
        let transfer_id = encode_hex(&summary.offer_id);
        let mut guard = self.lock_state();
        if !guard.offers.queue_outbound(peer, summary.clone(), now) {
            return false;
        }
        guard
            .transfers
            .entry(transfer_id.clone())
            .or_insert_with(|| {
                let mut tracked = TrackedTransfer::new(transfer_id, summary.total_bytes, now);
                tracked.state = TransferLifecycle::Queued;
                tracked.outbound = true;
                tracked.file_count = summary.file_count;
                tracked.root_hash = Some(summary.root_hash);
                tracked
            });
        true
    }

    /// Records that the peer received a queued offer.
    pub fn mark_offer_delivered(&self, offer_id: &OfferId) {
        // The peer may already have answered, in which case there is nothing to record.
        if self
            .transition_offer(offer_id, OfferState::Delivered)
            .is_ok()
        {
            self.events.emit(CoreEvent::OfferStateChanged {
                offer_id: *offer_id,
                state: OfferState::Delivered.label(),
                reason: None,
            });
        }
    }

    /// Gives up on an offer that could not be delivered and will not be retried.
    pub fn abandon_offer(&self, offer_id: &OfferId, reason: &str) {
        self.fail_offer(offer_id, reason);
        self.fail_transfer_state(&encode_hex(offer_id));
    }

    pub(super) fn create_share_ticket(
        &self,
        share: &PreparedShare,
        expires_at_unix: u64,
        primary_source: Option<PathBuf>,
        source_files: Vec<(PathBuf, FileFingerprint)>,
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
            tracked.outbound = true;
            tracked.file_count = share.file_count;
            tracked.root_hash = Some(share.root_hash);
            tracked.source_path = primary_source;
            tracked.source_files = source_files;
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
/// name (resolving `.` / `..` via `canonicalize`) so the receiver gets the folder back
/// instead of its loose contents.
fn keep_folder_name(root: &Path, entries: &mut [ScannedFile]) {
    if entries.iter().all(|e| e.abs_path == root) {
        return;
    }
    let folder_name = root
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .or_else(|| {
            std::fs::canonicalize(root)
                .ok()
                .and_then(|canon| canon.file_name().map(std::ffi::OsStr::to_os_string))
        });
    let Some(name) = folder_name else {
        return;
    };
    for entry in entries {
        entry.rel_path = Path::new(&name).join(&entry.rel_path);
    }
}
