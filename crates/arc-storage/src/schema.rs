//! `redb` schema definitions and startup version verification (`I16`).

use redb::{
    Database, ReadOnlyDatabase, ReadableDatabase, ReadableTable, TableDefinition, TableError,
};

use crate::error::StorageError;

/// Current on-disk database schema version.
pub const SCHEMA_VERSION: u32 = 2;

/// Key in [`META_TABLE`] holding the database schema version (`u32`).
pub const META_SCHEMA_VERSION_KEY: &str = "schema_version";

/// Metadata table storing schema version and database-level markers.
pub const META_TABLE: TableDefinition<'_, &str, u32> = TableDefinition::new("meta");

/// Active/paused resume records keyed by `transfer_id`.
pub const RESUMES_TABLE: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("resumes");

/// Transfer history records keyed by monotonically increasing sequence ID (`u64`).
pub const HISTORY_TABLE: TableDefinition<'_, u64, &[u8]> = TableDefinition::new("history");

/// Sender BLAKE3 hash cache keyed by raw OS-encoded path bytes.
pub const HASH_CACHE_TABLE: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("hash_cache");

/// Versioned configuration entries keyed by config key (`&str`).
pub const CONFIG_TABLE: TableDefinition<'_, &str, &[u8]> = TableDefinition::new("config");

/// Trusted contacts serialized by `arc-identity`, keyed by `identity_pub` (`[u8; 32]`).
pub const CONTACTS_TABLE: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("contacts");

/// Revoked identity and device keys (`[kind(0=id,1=dev), key..32] -> 1`).
pub const REVOCATIONS_TABLE: TableDefinition<'_, &[u8], u8> = TableDefinition::new("revocations");

/// Persisted pending inbound offers keyed by `offer_id` (`[u8; 16]`).
pub const PENDING_OFFERS_TABLE: TableDefinition<'_, &[u8], &[u8]> =
    TableDefinition::new("pending_offers");

/// Persisted outbound offer outbox entries keyed by `offer_id` (`[u8; 16]`).
pub const OUTBOX_TABLE: TableDefinition<'_, &[u8], &[u8]> = TableDefinition::new("outbox");

/// Checks the schema version on an existing database in read-only mode without modifying disk.
pub(crate) fn preflight_read_only_schema(db: &ReadOnlyDatabase) -> Result<(), StorageError> {
    let read_txn = db.begin_read()?;
    match read_txn.open_table(META_TABLE) {
        Ok(table) => {
            if let Some(guard) = table.get(META_SCHEMA_VERSION_KEY)? {
                let found = guard.value();
                if found > SCHEMA_VERSION {
                    return Err(StorageError::IncompatibleSchema {
                        found,
                        supported: SCHEMA_VERSION,
                    });
                }
            }
            Ok(())
        }
        Err(TableError::TableDoesNotExist(_)) => Ok(()),
        Err(err) => Err(StorageError::Table(err)),
    }
}

/// Verifies the stored schema version or initializes all tables for a fresh database.
pub(crate) fn check_or_init_schema(db: &Database) -> Result<(), StorageError> {
    let needs_init = {
        let read_txn = db.begin_read()?;
        match read_txn.open_table(META_TABLE) {
            Ok(table) => {
                if let Some(guard) = table.get(META_SCHEMA_VERSION_KEY)? {
                    let found = guard.value();
                    if found > SCHEMA_VERSION {
                        return Err(StorageError::IncompatibleSchema {
                            found,
                            supported: SCHEMA_VERSION,
                        });
                    }
                    false
                } else {
                    true
                }
            }
            Err(TableError::TableDoesNotExist(_)) => true,
            Err(err) => return Err(StorageError::Table(err)),
        }
    };

    let needs_upgrade = if needs_init {
        false
    } else {
        let read_txn = db.begin_read()?;
        let table = read_txn.open_table(META_TABLE)?;
        match table.get(META_SCHEMA_VERSION_KEY)? {
            Some(guard) => guard.value() < SCHEMA_VERSION,
            None => true,
        }
    };

    if needs_init || needs_upgrade {
        let write_txn = db.begin_write()?;
        {
            let mut meta = write_txn.open_table(META_TABLE)?;
            let existing_version = meta.get(META_SCHEMA_VERSION_KEY)?.map(|g| g.value());
            if let Some(found) = existing_version {
                if found > SCHEMA_VERSION {
                    return Err(StorageError::IncompatibleSchema {
                        found,
                        supported: SCHEMA_VERSION,
                    });
                }
                if found < SCHEMA_VERSION {
                    meta.insert(META_SCHEMA_VERSION_KEY, SCHEMA_VERSION)?;
                }
            } else {
                meta.insert(META_SCHEMA_VERSION_KEY, SCHEMA_VERSION)?;
            }
            let _ = write_txn.open_table(RESUMES_TABLE)?;
            let _ = write_txn.open_table(HISTORY_TABLE)?;
            let _ = write_txn.open_table(HASH_CACHE_TABLE)?;
            let _ = write_txn.open_table(CONFIG_TABLE)?;
            let _ = write_txn.open_table(CONTACTS_TABLE)?;
            let _ = write_txn.open_table(REVOCATIONS_TABLE)?;
            let _ = write_txn.open_table(PENDING_OFFERS_TABLE)?;
            let _ = write_txn.open_table(OUTBOX_TABLE)?;
        }
        write_txn.commit()?;
    }

    Ok(())
}
