#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Integration tests for resume persistence, startup reconciliation, history retention, and `.arc-tmp` janitor.
//!
//! `docs/ARC-PLAN.md` §10.3 catalog coverage:
//! - `C11`: Partial file left from earlier run resumes by hash match; unrelated partials untouched.
//! - `C13`: Crash before rename preserves intact partials as resumable and cleans vanished orphans.
//! - `C14`: Crash between rename and history write reconciles cleanly on startup.
//! - `D01`–`D03`: Persist verified bitfields across restarts without re-transferring verified chunks.
//! - `L05`: History retention enforces 200 entries max and 90-day age cap.
//! - `L07`: Temp dir leaks cleaned by janitor for stale `.partial` files while keeping active ones.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use arc_storage::{
    ArcStore, HistoryRecord, HistoryStatus, MAX_HISTORY_AGE_SECS, MAX_HISTORY_ENTRIES,
    PersistThrottle, RangeBitfield, ResumeRecord, janitor_clean_tmp,
};
use tempfile::tempdir;

fn sample_resume(
    transfer_id: &str,
    root_hash: [u8; 32],
    temp_path: PathBuf,
    dest_path: PathBuf,
    total_bytes: u64,
    chunk_count: u64,
) -> ResumeRecord {
    let bf = RangeBitfield::new(chunk_count);
    ResumeRecord {
        transfer_id: transfer_id.to_owned(),
        root_hash,
        peer_id: "peer-1234".to_owned(),
        file_name: "archive.tar.zst".to_owned(),
        total_bytes,
        chunk_size: 16_384,
        chunk_count,
        bitfield_bytes: bf.to_bytes(),
        temp_path,
        dest_path,
        paused: false,
        created_at_unix: 1_700_000_000,
        updated_at_unix: 1_700_000_000,
        ticket: None,
        out_dir: None,
    }
}

fn sample_history(
    transfer_id: &str,
    dest_path: PathBuf,
    root_hash: [u8; 32],
    completed_at_unix: u64,
) -> HistoryRecord {
    HistoryRecord {
        transfer_id: transfer_id.to_owned(),
        peer_id: "peer-1234".to_owned(),
        file_name: "file.bin".to_owned(),
        dest_path,
        total_bytes: 4096,
        root_hash,
        status: HistoryStatus::Completed,
        completed_at_unix,
        error_reason: None,
        files: Vec::new(),
    }
}

/// `D01`–`D03` & `D12`: Resume CRUD, bitfield round-trip across reopen, pause state, and throttle.
#[test]
fn d01_d03_resume_crud_pause_and_throttle() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("arc.redb");
    let temp_file = dir.path().join(".arc-tmp").join("t1.partial");
    let dest_file = dir.path().join("downloads").join("archive.tar.zst");

    let mut throttle = PersistThrottle::new(1024, 5);
    throttle.record_flushed(0, 1_700_000_000);
    assert!(!throttle.should_flush(512, 1_700_000_002));
    assert!(throttle.should_flush(1024, 1_700_000_002));
    assert!(throttle.should_flush(512, 1_700_000_005));

    {
        let store = ArcStore::open(&db_path).unwrap();
        let mut rec = sample_resume(
            "tr-01",
            [0xAA; 32],
            temp_file.clone(),
            dest_file.clone(),
            65_536,
            4,
        );
        let mut bf = rec.bitfield().unwrap();
        bf.mark_verified(0).unwrap();
        bf.mark_verified(2).unwrap();
        rec.set_bitfield(&bf);
        store.upsert_resume(&rec).unwrap();

        assert!(store.set_paused("tr-01", true, 1_700_000_010).unwrap());
        assert!(!store.set_paused("missing", true, 1_700_000_010).unwrap());
    }

    // Reopen store to simulate daemon restart (`D01`-`D03`).
    let store = ArcStore::open(&db_path).unwrap();
    let loaded = store.get_resume("tr-01").unwrap().expect("resume exists");
    assert!(loaded.paused);
    assert_eq!(loaded.updated_at_unix, 1_700_000_010);
    let bf = loaded.bitfield().unwrap();
    assert!(bf.is_verified(0));
    assert!(!bf.is_verified(1));
    assert!(bf.is_verified(2));
    assert!(!bf.is_verified(3));
    assert_eq!(bf.missing_ranges(), vec![1..2, 3..4]);

    assert_eq!(store.list_resumes().unwrap().len(), 1);
    assert!(store.remove_resume("tr-01").unwrap());
    assert!(!store.remove_resume("tr-01").unwrap());
    assert_eq!(store.list_resumes().unwrap(), Vec::new());
}

/// `C13` & `C14`: Startup reconciliation promotes finished files, drops vanished orphans, and keeps intact partials.
#[test]
fn c13_c14_startup_reconciliation() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("arc.redb");
    let tmp_dir = dir.path().join(".arc-tmp");
    let dl_dir = dir.path().join("downloads");
    fs::create_dir_all(&tmp_dir).unwrap();
    fs::create_dir_all(&dl_dir).unwrap();

    // C14: `dest_path` already exists with exact matching size (crash between rename & history write).
    let c14_dest = dl_dir.join("published.bin");
    fs::write(&c14_dest, vec![7u8; 2048]).unwrap();
    let c14_temp = tmp_dir.join("c14.partial");

    // C13 (orphaned): neither `dest_path` nor `temp_path` exists.
    let c13_orphan_dest = dl_dir.join("orphan.bin");
    let c13_orphan_temp = tmp_dir.join("orphan.partial");

    // C13 (resumable): `temp_path` exists on disk, `dest_path` does not.
    let c13_resume_dest = dl_dir.join("resumable.bin");
    let c13_resume_temp = tmp_dir.join("resumable.partial");
    fs::write(&c13_resume_temp, vec![1u8; 512]).unwrap();

    let store = ArcStore::open(&db_path).unwrap();
    store
        .upsert_resume(&sample_resume(
            "c14-done",
            [0x11; 32],
            c14_temp,
            c14_dest.clone(),
            2048,
            2,
        ))
        .unwrap();
    store
        .upsert_resume(&sample_resume(
            "c13-orphan",
            [0x22; 32],
            c13_orphan_temp,
            c13_orphan_dest,
            4096,
            4,
        ))
        .unwrap();
    store
        .upsert_resume(&sample_resume(
            "c13-resumable",
            [0x33; 32],
            c13_resume_temp,
            c13_resume_dest,
            4096,
            4,
        ))
        .unwrap();

    let report = store.reconcile_on_startup(1_700_000_500).unwrap();
    assert_eq!(report.promoted, vec!["c14-done".to_owned()]);
    assert_eq!(report.orphaned, vec!["c13-orphan".to_owned()]);
    assert_eq!(report.resumable, vec!["c13-resumable".to_owned()]);

    // Only `c13-resumable` remains in resumes table.
    let remaining: Vec<String> = store
        .list_resumes()
        .unwrap()
        .into_iter()
        .map(|r| r.transfer_id)
        .collect();
    assert_eq!(remaining, vec!["c13-resumable".to_owned()]);

    // `c14-done` was promoted to completed history and is queryable by path and hash.
    let by_path = store.find_history_by_path(&c14_dest).unwrap();
    assert_eq!(by_path.len(), 1);
    assert_eq!(by_path[0].transfer_id, "c14-done");
    assert_eq!(by_path[0].status, HistoryStatus::Completed);

    let by_hash = store.find_history_by_hash([0x11; 32]).unwrap();
    assert_eq!(by_hash.len(), 1);
    assert_eq!(by_hash[0].dest_path, c14_dest);
}

/// `L05`: History enforces max 200 entries and 90-day age pruning, plus `arc verify`/`D18` lookups.
#[test]
fn l05_history_retention_cap_and_age_pruning() {
    let dir = tempdir().unwrap();
    let store = ArcStore::open(dir.path().join("arc.redb")).unwrap();

    let base_ts = 1_700_000_000u64;
    // Insert an old record that will exceed 90 days when `now_unix` advances.
    let old_path = PathBuf::from("/downloads/old.bin");
    store
        .append_history(
            &sample_history("old-1", old_path.clone(), [0xEE; 32], base_ts),
            base_ts,
        )
        .unwrap();

    let later_ts = base_ts
        .saturating_add(MAX_HISTORY_AGE_SECS)
        .saturating_add(1);
    // Insert 205 newer entries; old-1 should be pruned by age, and total capped at 200.
    for i in 0..205u64 {
        let hash = [u8::try_from(i.checked_rem(250).unwrap()).unwrap(); 32];
        let ts = later_ts.saturating_add(i);
        let rec = sample_history(
            &format!("tr-{i:03}"),
            PathBuf::from(format!("/downloads/file-{i}.bin")),
            hash,
            ts,
        );
        store.append_history(&rec, ts).unwrap();
    }

    assert_eq!(store.find_history_by_path(&old_path).unwrap(), Vec::new());

    let all = store.list_history(500).unwrap();
    assert_eq!(all.len(), MAX_HISTORY_ENTRIES);
    // Newest-first ordering: `tr-204` first, `tr-005` last (`tr-000..=tr-004` evicted).
    assert_eq!(all.first().unwrap().transfer_id, "tr-204");
    assert_eq!(all.last().unwrap().transfer_id, "tr-005");

    // Lookup by path and hash for retained entries.
    let path_hits = store
        .find_history_by_path(Path::new("/downloads/file-204.bin"))
        .unwrap();
    assert_eq!(path_hits.len(), 1);
    assert_eq!(path_hits[0].transfer_id, "tr-204");
}

/// `C11` & `L07`: `.arc-tmp` janitor deletes stale `.partial` files while keeping active and young partials.
#[test]
fn c11_l07_janitor_cleans_stale_partials_keeps_active() {
    let dir = tempdir().unwrap();
    let tmp_dir = dir.path().join(".arc-tmp");
    fs::create_dir_all(&tmp_dir).unwrap();

    let now_sys = SystemTime::now();
    let now_unix = now_sys.duration_since(UNIX_EPOCH).unwrap().as_secs();

    let stale_partial = tmp_dir.join("stale.partial");
    let active_partial = tmp_dir.join("active.partial");
    let young_partial = tmp_dir.join("young.partial");
    let unrelated_file = tmp_dir.join("notes.txt");

    for p in [
        &stale_partial,
        &active_partial,
        &young_partial,
        &unrelated_file,
    ] {
        let mut f = File::create(p).unwrap();
        f.write_all(b"data").unwrap();
    }

    // Backdate `stale.partial` and `active.partial` by 2 days; keep `young.partial` recent.
    let two_days_ago = now_sys - Duration::from_hours(48);
    File::options()
        .write(true)
        .open(&stale_partial)
        .unwrap()
        .set_modified(two_days_ago)
        .unwrap();
    File::options()
        .write(true)
        .open(&active_partial)
        .unwrap()
        .set_modified(two_days_ago)
        .unwrap();

    let mut active = HashSet::new();
    active.insert(active_partial.clone());

    let deleted = janitor_clean_tmp(&tmp_dir, &active, 86_400, now_unix).unwrap();
    assert_eq!(deleted, vec![stale_partial.clone()]);
    assert!(!stale_partial.exists());
    assert!(active_partial.exists(), "active partial must be kept");
    assert!(young_partial.exists(), "young partial must be kept");
    assert!(
        unrelated_file.exists(),
        "non-.partial files must not be touched"
    );
}

#[test]
fn d03_throttle_accessors_bitfield_and_janitor_edges() {
    let throttle = PersistThrottle::with_baseline(2048, 10, 512, 1_000);
    assert_eq!(throttle.min_bytes(), 2048);
    assert_eq!(throttle.min_interval_secs(), 10);
    assert_eq!(throttle.last_flushed_bytes(), 512);
    assert_eq!(throttle.last_flushed_unix(), 1_000);
    assert!(!throttle.should_flush(1000, 1_005));
    assert!(throttle.should_flush(2560, 1_005));

    let mut bf = RangeBitfield::try_new(10).unwrap();
    bf.mark_verified(9).unwrap();
    assert!(!bf.is_verified(99));
    assert!(RangeBitfield::from_bytes(10, &[0xFF]).is_err());
    assert!(RangeBitfield::from_bytes(10, &[0x00, 0xFF]).is_err());

    let dir = tempdir().unwrap();
    let missing_tmp = dir.path().join("missing-arc-tmp");
    assert_eq!(
        ArcStore::janitor_clean_tmp(&missing_tmp, std::iter::empty::<PathBuf>(), 60, 2_000)
            .unwrap(),
        Vec::<PathBuf>::new()
    );
    let tmp_dir = dir.path().join(".arc-tmp");
    fs::create_dir_all(tmp_dir.join("nested-dir")).unwrap();
    assert_eq!(
        ArcStore::janitor_clean_tmp(&tmp_dir, std::iter::empty::<PathBuf>(), 60, 2_000).unwrap(),
        Vec::<PathBuf>::new()
    );
}
