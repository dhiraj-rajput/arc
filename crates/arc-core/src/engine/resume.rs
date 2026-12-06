//! Resume records for ticket downloads, so a download interrupted by a daemon crash or
//! restart can be started again without the user running `get` a second time.

use super::{ArcEngine, Clock, DataPlane, EventSink, Fs, Path, PathBuf, Ticket, Transport};
use arc_storage::ResumeRecord;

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
        let record = ResumeRecord {
            transfer_id: transfer_id.to_owned(),
            root_hash: ticket.root_hash,
            peer_id: super::encode_hex(&ticket.endpoint_id),
            file_name: ticket.file_name.clone(),
            total_bytes: ticket.total_bytes,
            chunk_size: 0,
            chunk_count: 0,
            bitfield_bytes: Vec::new(),
            temp_path: out_dir
                .join(".arc-tmp")
                .join(format!("{transfer_id}.partial")),
            dest_path: out_dir.join(safe_rel),
            paused: false,
            created_at_unix: now,
            updated_at_unix: now,
            ticket: Some(encoded_ticket.to_owned()),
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
