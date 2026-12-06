//! What peers are downloading from this node.

use super::{ArcEngine, TransferLifecycle};
use crate::state::{OfferDirection, OfferState, encode_hex};
use crate::traits::{Clock, CoreEvent, DataPlane, EndpointId, EventSink, Fs, RootHash, Transport};

/// State label of progress events describing content a peer is downloading from this node.
const SENDING: &str = "sending";

/// One observation of a peer downloading content served by this node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadReport {
    /// Downloading peer, when the transport knows it.
    pub peer: Option<EndpointId>,
    /// Root hash the peer asked for.
    pub root_hash: RootHash,
    /// Payload bytes the peer holds after this request so far.
    pub bytes: u64,
    /// The request ended successfully.
    pub finished: bool,
    /// The request asked for nothing but the root blob. For a share of several files that is
    /// only the file list, so finishing it does not finish the share.
    pub root_only: bool,
}

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Matches an upload to the share or offer it serves, records it and tells listeners.
    /// Returns the transfer it was counted against.
    ///
    /// A ticket has no reply from the receiver, so finishing the upload completes it. An offer
    /// is completed by the receiver's own reply.
    pub fn report_upload(&self, report: &UploadReport) -> Option<String> {
        let now_ms = self.clock.now_unix().saturating_mul(1000);
        let (transfer_id, is_ticket, bytes, total, files) = {
            let mut guard = self.lock_state();
            let offer = report.peer.and_then(|peer| {
                guard
                    .offers
                    .non_terminal_offers_for_peers(&[peer])
                    .into_iter()
                    .filter_map(|id| guard.offers.get(&id))
                    .find(|rec| {
                        rec.direction == OfferDirection::Outbound
                            && rec.summary.root_hash == report.root_hash
                            && !matches!(rec.state, OfferState::Queued)
                    })
                    .map(|rec| encode_hex(&rec.summary.offer_id))
            });
            let is_ticket = offer.is_none();
            let transfer_id = offer.unwrap_or_else(|| encode_hex(&report.root_hash[..16]));
            let entry = guard.transfers.get_mut(&transfer_id)?;
            if entry.state.is_terminal() {
                return None;
            }
            let bytes = report.bytes.min(entry.total_bytes);
            entry.bytes_transferred = bytes;
            entry.estimator.record(bytes, entry.total_bytes, now_ms);
            entry.state = TransferLifecycle::Active;
            (
                transfer_id,
                is_ticket,
                bytes,
                entry.total_bytes,
                entry.file_count,
            )
        };

        let whole = files <= 1 || !report.root_only;
        if is_ticket && report.finished && whole {
            if let Some(entry) = self.lock_state().transfers.get_mut(&transfer_id) {
                // The ticket stays valid for further downloads.
                entry.state = TransferLifecycle::Queued;
                entry.bytes_transferred = total;
            }
            self.events.emit(CoreEvent::TransferComplete {
                transfer_id: transfer_id.clone(),
                files_received: files,
                bytes_received: total,
            });
        } else {
            self.events.emit(CoreEvent::TransferProgress {
                transfer_id: transfer_id.clone(),
                state: SENDING,
                bytes_transferred: bytes,
                total_bytes: total,
            });
        }
        Some(transfer_id)
    }
}
