//! Resume records.

use super::ArcStore;
use crate::error::StorageError;
use crate::models::ResumeRecord;
use crate::schema::RESUMES_TABLE;
use redb::{ReadableDatabase, ReadableTable};

impl ArcStore {
    /// Inserts or updates a resume record keyed by `record.transfer_id`.
    pub fn upsert_resume(&self, record: &ResumeRecord) -> Result<(), StorageError> {
        let encoded = serde_json::to_vec(record)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(RESUMES_TABLE)?;
            table.insert(record.transfer_id.as_str(), encoded.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Fetches a resume record by `transfer_id`.
    pub fn get_resume(&self, transfer_id: &str) -> Result<Option<ResumeRecord>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(RESUMES_TABLE)?;
        match table.get(transfer_id)? {
            Some(guard) => {
                let record = serde_json::from_slice(guard.value())?;
                Ok(Some(record))
            }
            None => Ok(None),
        }
    }

    /// Lists all persisted resume records sorted by `created_at_unix` ascending, then `transfer_id`.
    pub fn list_resumes(&self) -> Result<Vec<ResumeRecord>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(RESUMES_TABLE)?;
        let mut records = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            let record: ResumeRecord = serde_json::from_slice(value.value())?;
            records.push(record);
        }
        records.sort_by(|a, b| {
            a.created_at_unix
                .cmp(&b.created_at_unix)
                .then_with(|| a.transfer_id.cmp(&b.transfer_id))
        });
        Ok(records)
    }

    /// Removes a resume record by `transfer_id`, returning `true` if one existed.
    pub fn remove_resume(&self, transfer_id: &str) -> Result<bool, StorageError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(RESUMES_TABLE)?;
            table.remove(transfer_id)?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Updates the paused flag on an existing resume record (`D12`), returning `true` if found.
    pub fn set_paused(
        &self,
        transfer_id: &str,
        paused: bool,
        now_unix: u64,
    ) -> Result<bool, StorageError> {
        let write_txn = self.db.begin_write()?;
        let updated = {
            let mut table = write_txn.open_table(RESUMES_TABLE)?;
            let existing = table
                .get(transfer_id)?
                .map(|guard| serde_json::from_slice::<ResumeRecord>(guard.value()))
                .transpose()?;
            if let Some(mut record) = existing {
                record.paused = paused;
                record.updated_at_unix = now_unix;
                let encoded = serde_json::to_vec(&record)?;
                table.insert(transfer_id, encoded.as_slice())?;
                true
            } else {
                false
            }
        };
        write_txn.commit()?;
        Ok(updated)
    }
}
