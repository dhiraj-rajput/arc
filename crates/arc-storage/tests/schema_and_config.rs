#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Integration tests for schema versioning, optimistic config CAS, and hash caching.
//!
//! `docs/ARC-PLAN.md` §10.3 catalog coverage:
//! - `F08`: Config edited by two clients at once fails stale writer with version conflict.
//! - `I16`: Downgrade to older version with newer DB schema refuses cleanly without corrupting DB.

use std::fs;

use arc_storage::{
    ArcStore, HashCacheEntry, META_SCHEMA_VERSION_KEY, META_TABLE, SCHEMA_VERSION, StorageError,
};
use redb::{Database, ReadableDatabase};
use tempfile::tempdir;

/// `I16`: Opening a database written with a newer `schema_version` returns `IncompatibleSchema`
/// and leaves the on-disk database completely untouched and uncorrupted.
#[test]
fn i16_refuses_newer_schema_without_modifying_db() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("future.redb");

    // Simulate a future version of `arcd` writing `SCHEMA_VERSION + 1`.
    let future_version = SCHEMA_VERSION.saturating_add(1);
    {
        let db = Database::create(&db_path).unwrap();
        let write_txn = db.begin_write().unwrap();
        {
            let mut meta = write_txn.open_table(META_TABLE).unwrap();
            meta.insert(META_SCHEMA_VERSION_KEY, future_version)
                .unwrap();
        }
        write_txn.commit().unwrap();
    }

    let bytes_before = fs::read(&db_path).unwrap();

    let err = ArcStore::open(&db_path).unwrap_err();
    assert!(
        matches!(
            err,
            StorageError::IncompatibleSchema {
                found,
                supported,
            } if found == future_version && supported == SCHEMA_VERSION
        ),
        "expected IncompatibleSchema, got {err:?}"
    );

    // Ensure the DB file was neither modified nor corrupted.
    let bytes_after = fs::read(&db_path).unwrap();
    assert_eq!(bytes_before, bytes_after);

    let db = Database::open(&db_path).unwrap();
    let read_txn = db.begin_read().unwrap();
    let meta = read_txn.open_table(META_TABLE).unwrap();
    assert_eq!(
        meta.get(META_SCHEMA_VERSION_KEY).unwrap().unwrap().value(),
        future_version
    );
}

/// `F08`: Config CAS enforces optimistic version checks across concurrent writers.
#[test]
fn f08_config_cas_conflict_and_progression() {
    let dir = tempdir().unwrap();
    let store = ArcStore::open(dir.path().join("arc.redb")).unwrap();

    assert!(store.get_config("theme").unwrap().is_none());

    // Creating with non-zero expected version fails against actual=0.
    let err = store.cas_config("theme", 1, r#""dark""#).unwrap_err();
    assert!(matches!(
        err,
        StorageError::ConfigVersionConflict {
            ref key,
            expected: 1,
            actual: 0,
        } if key == "theme"
    ));

    // Initial insert at expected_version=0 succeeds and advances to version 1.
    let v1 = store.cas_config("theme", 0, r#""dark""#).unwrap();
    assert_eq!(v1.version, 1);
    assert_eq!(v1.value_json, r#""dark""#);

    // Client A updates from v1 -> v2.
    let v2 = store.cas_config("theme", 1, r#""light""#).unwrap();
    assert_eq!(v2.version, 2);

    // Client B still holding stale version 1 gets `ConfigVersionConflict` without overwriting v2.
    let err = store.cas_config("theme", 1, r#""solarized""#).unwrap_err();
    assert!(matches!(
        err,
        StorageError::ConfigVersionConflict {
            ref key,
            expected: 1,
            actual: 2,
        } if key == "theme"
    ));

    let current = store.get_config("theme").unwrap().unwrap();
    assert_eq!(current, v2);
}

/// Hash cache hits only when `(path, size, mtime_ns, inode)` all match and misses on any change.
#[test]
fn hash_cache_hit_and_invalidation_on_stat_change() {
    let dir = tempdir().unwrap();
    let store = ArcStore::open(dir.path().join("arc.redb")).unwrap();
    let path = dir.path().join("payload.iso");

    let entry = HashCacheEntry {
        size: 1_048_576,
        mtime_ns: 1_700_000_000_123_456_789,
        inode: 42_001,
        blake3_hash: [0x5A; 32],
    };
    store.put_cached_hash(&path, entry).unwrap();

    assert_eq!(
        store
            .get_cached_hash(&path, entry.size, entry.mtime_ns, entry.inode)
            .unwrap(),
        Some([0x5A; 32])
    );

    // Any stat change or different path yields a cache miss.
    assert_eq!(
        store
            .get_cached_hash(
                &path,
                entry.size.saturating_add(1),
                entry.mtime_ns,
                entry.inode
            )
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .get_cached_hash(
                &path,
                entry.size,
                entry.mtime_ns.saturating_add(1),
                entry.inode
            )
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .get_cached_hash(
                &path,
                entry.size,
                entry.mtime_ns,
                entry.inode.saturating_add(1)
            )
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .get_cached_hash(
                dir.path().join("other.iso"),
                entry.size,
                entry.mtime_ns,
                entry.inode
            )
            .unwrap(),
        None
    );
}
