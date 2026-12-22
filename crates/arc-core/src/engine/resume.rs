//! Resume records for ticket and offer downloads, enabling restart recovery (`C13`–`C14`, `D12`).

use std::path::{Path, PathBuf};

use arc_proto::Ticket;
use arc_storage::ResumeRecord;

use super::{ArcEngine, Clock, DataPlane, EventSink, Fs, Transport, encode_hex};
use crate::error::CoreError;
use crate::state::OfferRecord;

/// A download that was running when the daemon last stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterruptedDownload {
    /// The transfer id the download was recorded under.
    pub transfer_id: String,
    /// The share ticket to fetch again.
    pub ticket: String,
    /// The folder to publish into.
    pub out_dir: PathBuf,
}

impl<T, D, C, F, E> ArcEngine<T, D, C, F, E>
where
    T: Transport,
    D: DataPlane,
    C: Clock,
    F: Fs,
    E: EventSink,
{
    /// Records that a ticket download has started. Failing to write the record never fails
    /// the download; it only means the download will not restart by itself.
    pub(super) fn persist_resume(
        &self,
        transfer_id: &str,
        ticket: &Ticket,
        encoded_ticket: &str,
        safe_rel: &Path,
        out_dir: &Path,
    ) {
        let Some(store) = &self.store else { return };
        let now = self.clock.now_unix();
        let temp_path = partial_temp_path(out_dir, &ticket.root_hash);
        let record = ResumeRecord {
            transfer_id: transfer_id.to_owned(),
            root_hash: ticket.root_hash,
            peer_id: encode_hex(&ticket.endpoint_id),
            file_name: ticket.file_name.clone(),
            total_bytes: ticket.total_bytes,
            chunk_size: 0,
            chunk_count: 0,
            bitfield_bytes: Vec::new(),
            temp_path,
            dest_path: out_dir.join(safe_rel),
            paused: false,
            created_at_unix: now,
            updated_at_unix: now,
            ticket: Some(encoded_ticket.to_owned()),
            out_dir: Some(out_dir.to_path_buf()),
        };
        let _ = store.upsert_resume(&record);
    }

    /// Records that an accepted peer offer download has started.
    pub(super) fn persist_offer_resume(
        &self,
        transfer_id: &str,
        offer: &OfferRecord,
        file_name: &str,
        safe_rel: &Path,
        out_dir: &Path,
    ) {
        let Some(store) = &self.store else { return };
        let now = self.clock.now_unix();
        let temp_path = partial_temp_path(out_dir, &offer.summary.root_hash);
        let record = ResumeRecord {
            transfer_id: transfer_id.to_owned(),
            root_hash: offer.summary.root_hash,
            peer_id: encode_hex(&offer.peer),
            file_name: file_name.to_owned(),
            total_bytes: offer.summary.total_bytes,
            chunk_size: 0,
            chunk_count: 0,
            bitfield_bytes: Vec::new(),
            temp_path,
            dest_path: out_dir.join(safe_rel),
            paused: false,
            created_at_unix: now,
            updated_at_unix: now,
            ticket: None,
            out_dir: Some(out_dir.to_path_buf()),
        };
        let _ = store.upsert_resume(&record);
    }

    /// Forgets a download that ended, whether it finished, failed or was cancelled.
    pub(super) fn drop_resume(&self, transfer_id: &str) {
        if let Some(store) = &self.store {
            let _ = store.remove_resume(transfer_id);
        }
    }

    /// Looks up a persisted [`ResumeRecord`] for `transfer_id` from the attached [`arc_storage::ArcStore`].
    pub fn persisted_resume_record(
        &self,
        transfer_id: &str,
    ) -> Result<Option<ResumeRecord>, CoreError> {
        let Some(store) = &self.store else {
            return Ok(None);
        };
        Ok(store.get_resume(transfer_id)?)
    }

    /// Downloads that were running when the daemon last stopped and are not paused.
    #[must_use]
    pub fn interrupted_downloads(&self) -> Vec<InterruptedDownload> {
        let Some(store) = &self.store else {
            return Vec::new();
        };
        let records = store.list_resumes().unwrap_or_default();
        records
            .into_iter()
            .filter(|record| !record.paused)
            .filter_map(|record| {
                Some(InterruptedDownload {
                    transfer_id: record.transfer_id,
                    ticket: record.ticket?,
                    out_dir: record.out_dir?,
                })
            })
            .collect()
    }
}

/// Builds `.arc-tmp/<64-hex BLAKE3>.partial`, matching `arc-safety` and `arc-transport-iroh`.
fn partial_temp_path(out_dir: &Path, root_hash: &[u8; 32]) -> PathBuf {
    let hex = encode_hex(root_hash);
    out_dir.join(".arc-tmp").join(format!("{hex}.partial"))
}
