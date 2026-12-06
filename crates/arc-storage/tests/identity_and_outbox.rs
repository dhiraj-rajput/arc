#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Integration tests for `v1 -> v2` schema migration, contacts, revocations,
//! persisted pending offers, and persistent outbox queue (`v2` storage).

use std::path::PathBuf;

use arc_storage::{
    ArcStore, CONFIG_TABLE, HASH_CACHE_TABLE, HISTORY_TABLE, HistoryRecord, HistoryStatus,
    META_SCHEMA_VERSION_KEY, META_TABLE, PersistedOutboxOffer, PersistedPendingOffer,
    RESUMES_TABLE, SCHEMA_VERSION,
};
use redb::{Database, ReadableDatabase as _};
use tempfile::tempdir;

#[test]
fn v1_to_v2_migration_preserves_history_and_initializes_phase4_tables() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy_v1.redb");

    let legacy_rec = HistoryRecord {
        transfer_id: "legacy-1".to_owned(),
        peer_id: "peer-1".to_owned(),
        file_name: "notes.txt".to_owned(),
        dest_path: PathBuf::from("/tmp/notes.txt"),
        total_bytes: 512,
        root_hash: [0x11; 32],
        status: HistoryStatus::Completed,
        completed_at_unix: 1_700_000_000,
        error_reason: None,
        files: Vec::new(),
    };

    {
        let db = Database::create(&db_path).unwrap();
        let write_txn = db.begin_write().unwrap();
        {
            let mut meta = write_txn.open_table(META_TABLE).unwrap();
            meta.insert(META_SCHEMA_VERSION_KEY, 1).unwrap();
            let _ = write_txn.open_table(RESUMES_TABLE).unwrap();
            let mut hist = write_txn.open_table(HISTORY_TABLE).unwrap();
            let encoded = serde_json::to_vec(&legacy_rec).unwrap();
            hist.insert(1u64, encoded.as_slice()).unwrap();
            let _ = write_txn.open_table(HASH_CACHE_TABLE).unwrap();
            let _ = write_txn.open_table(CONFIG_TABLE).unwrap();
        }
        write_txn.commit().unwrap();
    }

    let store = ArcStore::open(&db_path).unwrap();
    let history = store.list_history(10).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].transfer_id, "legacy-1");
    drop(store);

    let db = Database::open(&db_path).unwrap();
    let read_txn = db.begin_read().unwrap();
    let meta = read_txn.open_table(META_TABLE).unwrap();
    assert_eq!(
        meta.get(META_SCHEMA_VERSION_KEY).unwrap().unwrap().value(),
        SCHEMA_VERSION
    );
}

#[test]
fn contacts_revocations_pending_offers_and_outbox_persist_across_reopen() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("phase4.redb");

    let id_a = [0xAA; 32];
    let dev_a = [0xBB; 32];
    let offer_id = [0x12; 16];
    let outbox_id = [0x34; 16];

    {
        let store = ArcStore::open(&db_path).unwrap();
        store
            .upsert_contact_blob(&id_a, b"contact-payload")
            .unwrap();
        store.add_revoked_identity(&[0xEE; 32]).unwrap();
        store.add_revoked_device(&dev_a).unwrap();

        store
            .upsert_pending_offer(&PersistedPendingOffer {
                offer_id,
                from_endpoint: dev_a,
                from_identity: Some(id_a),
                root_hash: [0x55; 32],
                file_count: 2,
                total_bytes: 4096,
                top_names: vec!["a.txt".to_owned()],
                note: Some("hi".to_owned()),
                state: "pending".to_owned(),
                created_at_unix: 100,
                expires_at_unix: 86_500,
            })
            .unwrap();

        store
            .upsert_outbox_offer(&PersistedOutboxOffer {
                offer_id: outbox_id,
                to_identity: id_a,
                target_endpoints: vec![dev_a],
                source_paths: vec![PathBuf::from("/tmp/x.bin")],
                root_hash: [0x77; 32],
                file_count: 1,
                total_bytes: 128,
                top_names: vec!["x.bin".to_owned()],
                note: None,
                attempts: 1,
                next_retry_unix: 105,
                created_at_unix: 100,
                expires_at_unix: 86_500,
            })
            .unwrap();
    }

    let store = ArcStore::open(&db_path).unwrap();
    assert_eq!(
        store.list_contact_blobs().unwrap(),
        vec![(id_a, b"contact-payload".to_vec())]
    );
    assert!(store.is_identity_revoked(&[0xEE; 32]).unwrap());
    assert!(!store.is_identity_revoked(&id_a).unwrap());
    assert!(store.is_device_revoked(&dev_a).unwrap());
    assert_eq!(store.list_revoked_identities().unwrap(), vec![[0xEE; 32]]);
    assert_eq!(store.list_revoked_devices().unwrap(), vec![dev_a]);

    assert_eq!(store.list_pending_offers().unwrap().len(), 1);
    assert_eq!(store.due_outbox_offers(104).unwrap(), Vec::new());
    assert_eq!(store.due_outbox_offers(105).unwrap().len(), 1);
    assert_eq!(store.due_outbox_offers(86_500).unwrap(), Vec::new());

    assert!(store.remove_pending_offer(&offer_id).unwrap());
    assert!(store.remove_outbox_offer(&outbox_id).unwrap());
    assert!(store.remove_contact_blob(&id_a).unwrap());
    assert_eq!(store.list_pending_offers().unwrap(), Vec::new());
    assert_eq!(store.list_outbox_offers().unwrap(), Vec::new());
    assert_eq!(store.list_contact_blobs().unwrap(), Vec::new());
}
