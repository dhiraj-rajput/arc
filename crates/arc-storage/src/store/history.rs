//! Transfer history.

use super::ArcStore;
use crate::error::StorageError;
use crate::models::HistoryRecord;
use crate::schema::HISTORY_TABLE;
use redb::{ReadableDatabase, ReadableTable, Table};
use std::path::Path;

/// Maximum number of retained transfer history entries (`L05`).
pub const MAX_HISTORY_ENTRIES: usize = 200;

/// Maximum age in seconds (90 days) for retained history entries (`L05`).
pub const MAX_HISTORY_AGE_SECS: u64 = 90 * 86_400;

pub(super) fn append_and_prune_history(
    table: &mut Table<'_, u64, &[u8]>,
    record: &HistoryRecord,
    now_unix: u64,
) -> Result<(), StorageError> {
    let next_seq = match table.last()? {
        Some((last_key, _)) => last_key.value().saturating_add(1),
        None => 1,
    };
    let encoded = serde_json::to_vec(record)?;
    table.insert(next_seq, encoded.as_slice())?;

    let mut entries: Vec<(u64, u64)> = Vec::new();
    let mut expired_keys: Vec<u64> = Vec::new();
    for item in table.iter()? {
        let (key, val) = item?;
        let seq = key.value();
        let rec: HistoryRecord = serde_json::from_slice(val.value())?;
        if now_unix.saturating_sub(rec.completed_at_unix) > MAX_HISTORY_AGE_SECS {
            expired_keys.push(seq);
        } else {
            entries.push((seq, rec.completed_at_unix));
        }
    }

    for seq in expired_keys {
        let _ = table.remove(seq)?;
    }

    if entries.len() > MAX_HISTORY_ENTRIES {
        entries
            .sort_by(|(seq_a, ts_a), (seq_b, ts_b)| ts_a.cmp(ts_b).then_with(|| seq_a.cmp(seq_b)));
        let overflow = entries.len().saturating_sub(MAX_HISTORY_ENTRIES);
        for (seq, _) in entries.into_iter().take(overflow) {
            let _ = table.remove(seq)?;
        }
    }

    Ok(())
}

impl ArcStore {
    /// Appends a history record and enforces `MAX_HISTORY_ENTRIES` and `MAX_HISTORY_AGE_SECS` (`L05`).
    pub fn append_history(
        &self,
        record: &HistoryRecord,
        now_unix: u64,
    ) -> Result<(), StorageError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(HISTORY_TABLE)?;
            append_and_prune_history(&mut table, record, now_unix)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Lists up to `limit` history entries ordered newest-first.
    pub fn list_history(&self, limit: usize) -> Result<Vec<HistoryRecord>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut records = self.read_history_newest_first()?;
        records.truncate(limit);
        Ok(records)
    }

    /// Finds history entries that published `path` (as the destination or as one of its files),
    /// ordered newest-first (for `arc verify`).
    pub fn find_history_by_path(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<Vec<HistoryRecord>, StorageError> {
        let target = path.as_ref();
        let records = self.read_history_newest_first()?;
        Ok(records
            .into_iter()
            .filter(|rec| rec.dest_path == target || rec.files.iter().any(|f| f.path == target))
            .collect())
    }

    /// Finds history entries matching `root_hash`, ordered newest-first (for `arc verify` and `D18`).
    pub fn find_history_by_hash(&self, hash: [u8; 32]) -> Result<Vec<HistoryRecord>, StorageError> {
        let records = self.read_history_newest_first()?;
        Ok(records
            .into_iter()
            .filter(|rec| rec.root_hash == hash || rec.files.iter().any(|f| f.blake3 == hash))
            .collect())
    }

    fn read_history_newest_first(&self) -> Result<Vec<HistoryRecord>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(HISTORY_TABLE)?;
        let mut items = Vec::new();
        for entry in table.iter()? {
            let (key, value) = entry?;
            let rec: HistoryRecord = serde_json::from_slice(value.value())?;
            items.push((key.value(), rec));
        }
        items.sort_by(|(seq_a, rec_a), (seq_b, rec_b)| {
            rec_b
                .completed_at_unix
                .cmp(&rec_a.completed_at_unix)
                .then_with(|| seq_b.cmp(seq_a))
        });
        Ok(items.into_iter().map(|(_, rec)| rec).collect())
    }
}
