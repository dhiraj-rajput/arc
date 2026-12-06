//! `redb`-backed persistent store, throttle helper, reconciliation, and `.arc-tmp` janitor.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use redb::{Database, ReadOnlyDatabase, ReadableDatabase, ReadableTable, Table};

use crate::error::StorageError;
use crate::models::{
    ConfigRecord, ContactBlobEntry, HashCacheEntry, HistoryRecord, HistoryStatus,
    PersistedOutboxOffer, PersistedPendingOffer, ReconcileReport, ResumeRecord,
};
use crate::schema::{
    CONFIG_TABLE, CONTACTS_TABLE, HASH_CACHE_TABLE, HISTORY_TABLE, OUTBOX_TABLE,
    PENDING_OFFERS_TABLE, RESUMES_TABLE, REVOCATIONS_TABLE, check_or_init_schema,
    preflight_read_only_schema,
};

/// Maximum number of retained transfer history entries (`L05`).
pub const MAX_HISTORY_ENTRIES: usize = 200;

/// Maximum age in seconds (90 days) for retained history entries (`L05`).
pub const MAX_HISTORY_AGE_SECS: u64 = 90 * 86_400;

/// Rate limiter governing how often resume bitfields are flushed to `redb` (§3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistThrottle {
    min_bytes: u64,
    min_interval_secs: u64,
    last_flushed_bytes: u64,
    last_flushed_unix: u64,
}

impl PersistThrottle {
    /// Creates a new throttle flushing after `min_bytes` or `min_interval_secs`.
    #[must_use]
    pub const fn new(min_bytes: u64, min_interval_secs: u64) -> Self {
        Self {
            min_bytes,
            min_interval_secs,
            last_flushed_bytes: 0,
            last_flushed_unix: 0,
        }
    }

    /// Creates a throttle initialized at an existing `(verified_bytes, now_unix)` baseline.
    #[must_use]
    pub const fn with_baseline(
        min_bytes: u64,
        min_interval_secs: u64,
        verified_bytes: u64,
        now_unix: u64,
    ) -> Self {
        Self {
            min_bytes,
            min_interval_secs,
            last_flushed_bytes: verified_bytes,
            last_flushed_unix: now_unix,
        }
    }

    /// Configured minimum verified-byte delta between flushes.
    #[must_use]
    pub const fn min_bytes(&self) -> u64 {
        self.min_bytes
    }

    /// Configured minimum interval in seconds between flushes.
    #[must_use]
    pub const fn min_interval_secs(&self) -> u64 {
        self.min_interval_secs
    }

    /// Total verified bytes at the last recorded flush.
    #[must_use]
    pub const fn last_flushed_bytes(&self) -> u64 {
        self.last_flushed_bytes
    }

    /// Unix timestamp (seconds) of the last recorded flush.
    #[must_use]
    pub const fn last_flushed_unix(&self) -> u64 {
        self.last_flushed_unix
    }

    /// Returns `true` when either the byte delta or elapsed time threshold has been reached.
    #[must_use]
    pub const fn should_flush(&self, verified_bytes: u64, now_unix: u64) -> bool {
        let bytes_delta = verified_bytes.saturating_sub(self.last_flushed_bytes);
        let time_delta = now_unix.saturating_sub(self.last_flushed_unix);
        bytes_delta >= self.min_bytes || time_delta >= self.min_interval_secs
    }

    /// Records that a bitfield flush occurred at `(verified_bytes, now_unix)`.
    pub const fn record_flushed(&mut self, verified_bytes: u64, now_unix: u64) {
        self.last_flushed_bytes = verified_bytes;
        self.last_flushed_unix = now_unix;
    }
}

/// Persistent embedded `redb` store for Arc daemon state.
#[derive(Debug)]
pub struct ArcStore {
    db: Database,
}

impl ArcStore {
    /// Opens or creates an `ArcStore` at `path`, refusing newer schemas without modifying disk (`I16`).
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        if path.exists()
            && fs::metadata(path)?.len() > 0
            && let Ok(ro_db) = ReadOnlyDatabase::open(path)
        {
            let check = preflight_read_only_schema(&ro_db);
            drop(ro_db);
            check?;
        }

        let db = Database::create(path)?;
        check_or_init_schema(&db)?;
        Ok(Self { db })
    }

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

    /// Reconciles persisted resume records against files on disk at startup (`C13`, `C14`).
    pub fn reconcile_on_startup(&self, now_unix: u64) -> Result<ReconcileReport, StorageError> {
        let resumes = self.list_resumes()?;
        let mut report = ReconcileReport::default();

        if resumes.is_empty() {
            return Ok(report);
        }

        let write_txn = self.db.begin_write()?;
        {
            let mut resume_table = write_txn.open_table(RESUMES_TABLE)?;
            let mut history_table = write_txn.open_table(HISTORY_TABLE)?;

            for rec in resumes {
                let dest_matches = match fs::metadata(&rec.dest_path) {
                    Ok(meta) => meta.is_file() && meta.len() == rec.total_bytes,
                    Err(_) => false,
                };

                if dest_matches {
                    let history_rec = HistoryRecord {
                        transfer_id: rec.transfer_id.clone(),
                        peer_id: rec.peer_id.clone(),
                        file_name: rec.file_name.clone(),
                        dest_path: rec.dest_path.clone(),
                        total_bytes: rec.total_bytes,
                        root_hash: rec.root_hash,
                        status: HistoryStatus::Completed,
                        completed_at_unix: now_unix,
                        error_reason: None,
                        files: Vec::new(),
                    };
                    append_and_prune_history(&mut history_table, &history_rec, now_unix)?;
                    let _ = resume_table.remove(rec.transfer_id.as_str())?;
                    report.promoted.push(rec.transfer_id);
                } else if !rec.temp_path.exists() {
                    let _ = resume_table.remove(rec.transfer_id.as_str())?;
                    report.orphaned.push(rec.transfer_id);
                } else {
                    report.resumable.push(rec.transfer_id);
                }
            }
        }
        write_txn.commit()?;

        Ok(report)
    }

    /// Looks up a cached BLAKE3 hash when `size`, `mtime_ns`, and `inode` all match.
    pub fn get_cached_hash(
        &self,
        path: impl AsRef<Path>,
        size: u64,
        mtime_ns: i128,
        inode: u64,
    ) -> Result<Option<[u8; 32]>, StorageError> {
        let key = path.as_ref().as_os_str().as_encoded_bytes();
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(HASH_CACHE_TABLE)?;
        let Some(guard) = table.get(key)? else {
            return Ok(None);
        };
        let entry: HashCacheEntry = serde_json::from_slice(guard.value())?;
        if entry.size == size && entry.mtime_ns == mtime_ns && entry.inode == inode {
            Ok(Some(entry.blake3_hash))
        } else {
            Ok(None)
        }
    }

    /// Stores or replaces a hash cache entry for `path`.
    pub fn put_cached_hash(
        &self,
        path: impl AsRef<Path>,
        entry: HashCacheEntry,
    ) -> Result<(), StorageError> {
        let key = path.as_ref().as_os_str().as_encoded_bytes();
        let encoded = serde_json::to_vec(&entry)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(HASH_CACHE_TABLE)?;
            table.insert(key, encoded.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Reads a versioned config record by `key`.
    pub fn get_config(&self, key: &str) -> Result<Option<ConfigRecord>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(CONFIG_TABLE)?;
        match table.get(key)? {
            Some(guard) => Ok(Some(serde_json::from_slice(guard.value())?)),
            None => Ok(None),
        }
    }

    /// Atomically updates `key` if its stored version equals `expected_version` (`0` for new keys, `F08`).
    pub fn cas_config(
        &self,
        key: &str,
        expected_version: u64,
        value_json: impl Into<String>,
    ) -> Result<ConfigRecord, StorageError> {
        let value_json = value_json.into();
        let write_txn = self.db.begin_write()?;
        let next_record = {
            let mut table = write_txn.open_table(CONFIG_TABLE)?;
            let actual_version = match table.get(key)? {
                Some(guard) => serde_json::from_slice::<ConfigRecord>(guard.value())?.version,
                None => 0,
            };
            if actual_version != expected_version {
                return Err(StorageError::ConfigVersionConflict {
                    key: key.to_owned(),
                    expected: expected_version,
                    actual: actual_version,
                });
            }
            let next = ConfigRecord {
                version: actual_version.saturating_add(1),
                value_json,
            };
            let encoded = serde_json::to_vec(&next)?;
            table.insert(key, encoded.as_slice())?;
            next
        };
        write_txn.commit()?;
        Ok(next_record)
    }

    /// Deletes stale `.partial` files in `tmp_dir` older than `max_age_secs` while keeping `active_temps` (`C11`, `L07`).
    pub fn janitor_clean_tmp<I, P>(
        tmp_dir: impl AsRef<Path>,
        active_temps: I,
        max_age_secs: u64,
        now_unix: u64,
    ) -> Result<Vec<PathBuf>, StorageError>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        janitor_clean_tmp(tmp_dir, active_temps, max_age_secs, now_unix)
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

    /// Inserts or updates a serialized contact blob keyed by `identity_pub` (`v2`).
    pub fn upsert_contact_blob(
        &self,
        identity_pub: &[u8; 32],
        blob: &[u8],
    ) -> Result<(), StorageError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(CONTACTS_TABLE)?;
            table.insert(identity_pub.as_slice(), blob)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Lists all serialized contact blobs (`v2`).
    pub fn list_contact_blobs(&self) -> Result<Vec<ContactBlobEntry>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(CONTACTS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (k, v) = entry?;
            if let Ok(key) = <[u8; 32]>::try_from(k.value()) {
                out.push((key, v.value().to_vec()));
            }
        }
        Ok(out)
    }

    /// Deletes a contact blob by `identity_pub`, returning `true` if present (`v2`).
    pub fn remove_contact_blob(&self, identity_pub: &[u8; 32]) -> Result<bool, StorageError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(CONTACTS_TABLE)?;
            table.remove(identity_pub.as_slice())?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Records a revoked long-term identity public key (`G10`, `v2`).
    pub fn add_revoked_identity(&self, identity_pub: &[u8; 32]) -> Result<(), StorageError> {
        self.insert_revocation(0, identity_pub)
    }

    /// Returns `true` when `identity_pub` is marked revoked (`G10`).
    pub fn is_identity_revoked(&self, identity_pub: &[u8; 32]) -> Result<bool, StorageError> {
        self.has_revocation(0, identity_pub)
    }

    /// Records a revoked individual device public key (`G14`, `v2`).
    pub fn add_revoked_device(&self, device_pub: &[u8; 32]) -> Result<(), StorageError> {
        self.insert_revocation(1, device_pub)
    }

    /// Returns `true` when `device_pub` is marked revoked (`G14`).
    pub fn is_device_revoked(&self, device_pub: &[u8; 32]) -> Result<bool, StorageError> {
        self.has_revocation(1, device_pub)
    }

    /// Lists all revoked long-term identity keys (`G10`).
    pub fn list_revoked_identities(&self) -> Result<Vec<[u8; 32]>, StorageError> {
        self.list_revocations_by_kind(0)
    }

    /// Lists all revoked device keys (`G14`).
    pub fn list_revoked_devices(&self) -> Result<Vec<[u8; 32]>, StorageError> {
        self.list_revocations_by_kind(1)
    }

    /// Persists or updates an inbound pending offer (`v2`, §6.6).
    pub fn upsert_pending_offer(&self, offer: &PersistedPendingOffer) -> Result<(), StorageError> {
        let encoded = serde_json::to_vec(offer)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(PENDING_OFFERS_TABLE)?;
            table.insert(offer.offer_id.as_slice(), encoded.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Lists all persisted inbound pending offers sorted by creation time ascending.
    pub fn list_pending_offers(&self) -> Result<Vec<PersistedPendingOffer>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PENDING_OFFERS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, val) = entry?;
            let offer: PersistedPendingOffer = serde_json::from_slice(val.value())?;
            out.push(offer);
        }
        out.sort_by_key(|o| o.created_at_unix);
        Ok(out)
    }

    /// Removes a persisted inbound pending offer by `offer_id`.
    pub fn remove_pending_offer(&self, offer_id: &[u8; 16]) -> Result<bool, StorageError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(PENDING_OFFERS_TABLE)?;
            table.remove(offer_id.as_slice())?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Persists or updates an outbound outbox offer (`H01`, `v2`).
    pub fn upsert_outbox_offer(&self, offer: &PersistedOutboxOffer) -> Result<(), StorageError> {
        let encoded = serde_json::to_vec(offer)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(OUTBOX_TABLE)?;
            table.insert(offer.offer_id.as_slice(), encoded.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Lists all persisted outbound outbox offers sorted by next retry time.
    pub fn list_outbox_offers(&self) -> Result<Vec<PersistedOutboxOffer>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(OUTBOX_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, val) = entry?;
            let offer: PersistedOutboxOffer = serde_json::from_slice(val.value())?;
            out.push(offer);
        }
        out.sort_by_key(|o| o.next_retry_unix);
        Ok(out)
    }

    /// Lists outbound outbox offers ready to retry at `now_unix` and not yet expired.
    pub fn due_outbox_offers(
        &self,
        now_unix: u64,
    ) -> Result<Vec<PersistedOutboxOffer>, StorageError> {
        Ok(self
            .list_outbox_offers()?
            .into_iter()
            .filter(|o| o.next_retry_unix <= now_unix && now_unix < o.expires_at_unix)
            .collect())
    }

    /// Removes an outbound outbox offer by `offer_id`.
    pub fn remove_outbox_offer(&self, offer_id: &[u8; 16]) -> Result<bool, StorageError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(OUTBOX_TABLE)?;
            table.remove(offer_id.as_slice())?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    fn insert_revocation(&self, kind: u8, key: &[u8; 32]) -> Result<(), StorageError> {
        let mut compound = [0u8; 33];
        compound[0] = kind;
        compound[1..].copy_from_slice(key);
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(REVOCATIONS_TABLE)?;
            table.insert(compound.as_slice(), 1)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    fn has_revocation(&self, kind: u8, key: &[u8; 32]) -> Result<bool, StorageError> {
        let mut compound = [0u8; 33];
        compound[0] = kind;
        compound[1..].copy_from_slice(key);
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(REVOCATIONS_TABLE)?;
        Ok(table.get(compound.as_slice())?.is_some())
    }

    fn list_revocations_by_kind(&self, kind: u8) -> Result<Vec<[u8; 32]>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(REVOCATIONS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (k, _) = entry?;
            let raw = k.value();
            if raw.len() == 33
                && raw[0] == kind
                && let Ok(key) = <[u8; 32]>::try_from(&raw[1..])
            {
                out.push(key);
            }
        }
        Ok(out)
    }
}

/// Deletes stale `.partial` files in `tmp_dir` older than `max_age_secs`, keeping `active_temps` intact (`C11`, `L07`).
pub fn janitor_clean_tmp<I, P>(
    tmp_dir: impl AsRef<Path>,
    active_temps: I,
    max_age_secs: u64,
    now_unix: u64,
) -> Result<Vec<PathBuf>, StorageError>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    let tmp_dir = tmp_dir.as_ref();
    if !tmp_dir.exists() {
        return Ok(Vec::new());
    }

    let mut active_set = HashSet::new();
    for path in active_temps {
        let p = path.as_ref();
        active_set.insert(p.to_path_buf());
        if let Ok(canon) = fs::canonicalize(p) {
            active_set.insert(canon);
        }
    }

    let mut deleted = Vec::new();
    for entry_res in fs::read_dir(tmp_dir)? {
        let entry = entry_res?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        let is_partial = path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".partial"));
        if !is_partial {
            continue;
        }

        let is_active = active_set.contains(&path)
            || fs::canonicalize(&path).is_ok_and(|canon| active_set.contains(&canon));
        if is_active {
            continue;
        }

        let meta = entry.metadata()?;
        let modified = meta.modified()?;
        let mtime_unix = modified
            .duration_since(UNIX_EPOCH)
            .map_or(0, |dur| dur.as_secs());
        if now_unix.saturating_sub(mtime_unix) > max_age_secs {
            fs::remove_file(&path)?;
            deleted.push(path);
        }
    }

    deleted.sort();
    Ok(deleted)
}

fn append_and_prune_history(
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
