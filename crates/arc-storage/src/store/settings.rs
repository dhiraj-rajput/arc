//! Cached file hashes and configuration values.

use super::ArcStore;
use crate::error::StorageError;
use crate::models::{ConfigRecord, HashCacheEntry};
use crate::schema::{CONFIG_TABLE, HASH_CACHE_TABLE};
use redb::{ReadableDatabase, ReadableTable};
use std::path::Path;

impl ArcStore {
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
}
