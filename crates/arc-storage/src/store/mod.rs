//! `ArcStore`: the daemon's redb database, one module per kind of record.

mod contacts;
mod history;
mod maintenance;
mod offers;
mod resume;
mod settings;
mod throttle;

use crate::error::StorageError;
use crate::schema::{check_or_init_schema, preflight_read_only_schema};
use redb::{Database, ReadOnlyDatabase};
use std::fs;
use std::path::Path;

use history::append_and_prune_history;
pub use history::{MAX_HISTORY_AGE_SECS, MAX_HISTORY_ENTRIES};
pub use maintenance::janitor_clean_tmp;
pub use throttle::PersistThrottle;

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
}
