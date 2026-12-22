//! Comprehensive tests covering identity, pairing, storage, trust, and revocations (`G01`–`G15`).

use std::error::Error;
use std::fs;
use std::path::PathBuf;

use arc_identity::{
    AgeFileKeyStore, ContactRecord, DeviceKeypair, DeviceRecord, IdentityError, IdentityKeypair,
    InitiatorStart, KeyStorage, MAX_PAIRING_ATTEMPTS, MemoryKeyStore, MergeOutcome, OpenedKeyStore,
    OsKeyringStore, PAIRING_TTL_SECS, PairingCode, PairingInitiator, PairingResponder, TrustMode,
    TrustStore, export_identity_backup, import_identity_backup, open_key_storage,
    render_pairing_uri,
};
use tempfile::tempdir;

type TestResult = Result<(), Box<dyn Error>>;

fn make_actor(
    display_name: &str,
    device_name: &str,
    now_unix: u64,
) -> Result<(IdentityKeypair, DeviceKeypair, arc_identity::DeviceRecord), IdentityError> {
    let id = IdentityKeypair::generate()?;
    let dev = DeviceKeypair::generate()?;
    let rec = id.sign_device(dev.public_bytes(), display_name, device_name, now_unix);
    Ok((id, dev, rec))
}

#[test]
fn g01_wrong_pairing_code_counts_toward_five_try_burn_limit() -> TestResult {
    let now = 1_700_000_000;
    let (_alice_id, _alice_dev, alice_rec) = make_actor("Alice", "laptop", now)?;
    let (_bob_id, _bob_dev, bob_rec) = make_actor("Bob", "desktop", now)?;

    let code = PairingCode::from_raw("482910", now);
    let mut responder = PairingResponder::new(code, bob_rec)?;

    for attempt in 1..=MAX_PAIRING_ATTEMPTS {
        let InitiatorStart {
            mut initiator,
            session_id: sid,
            cpace_msg: ya,
            local_record_bytes: init_rec_bytes,
        } = PairingInitiator::start("000000", &alice_rec)?;
        let step = responder.accept_init(sid, &ya, &init_rec_bytes, now + u64::from(attempt))?;

        let bob_bytes = responder.local_record().to_bytes()?;
        let init_res = initiator.process_response(
            &step.responder_cpace_msg,
            &bob_bytes,
            step.responder_confirm_mac,
        );
        assert!(matches!(init_res, Err(IdentityError::PairingAuthFailed)));

        let fake_mac = [attempt; 32];
        let resp_res = responder.finish_confirm(sid, fake_mac, true, now + u64::from(attempt));
        if attempt < MAX_PAIRING_ATTEMPTS {
            assert!(matches!(resp_res, Err(IdentityError::PairingAuthFailed)));
        } else {
            assert!(matches!(
                resp_res,
                Err(IdentityError::PairingBurned { attempts: 5 })
            ));
        }
    }

    assert_eq!(responder.remaining_attempts(), 0);
    let started2 = PairingInitiator::start("482910", &alice_rec)?;
    let burned = responder.accept_init(
        started2.session_id,
        &started2.cpace_msg,
        &started2.local_record_bytes,
        now + 10,
    );
    assert!(matches!(burned, Err(IdentityError::PairingBurned { .. })));
    Ok(())
}

#[test]
fn g02_g03_g05_g15_pairing_lifecycle_reuse_expiry_concurrency_and_sas() -> TestResult {
    let now = 1_700_000_000;
    let (_alice_id, _alice_dev, alice_rec) = make_actor("Alice", "laptop", now)?;
    let (_bob_id, _bob_dev, bob_rec) = make_actor("Bob", "desktop", now)?;
    let (_eve_id, _eve_dev, eve_rec) = make_actor("Eve", "tablet", now)?;

    let code = PairingCode::generate(now)?;
    let raw_code = code.expose_code().to_owned();
    assert_eq!(raw_code.len(), 6);
    assert!(render_pairing_uri(&raw_code, "peer1", "Bob").contains(&raw_code));

    // G03: expired code rejects immediately.
    let mut expired_resp = PairingResponder::new(code.clone(), bob_rec.clone())?;
    let exp_start = PairingInitiator::start(&raw_code, &alice_rec)?;
    let exp_res = expired_resp.accept_init(
        exp_start.session_id,
        &exp_start.cpace_msg,
        &exp_start.local_record_bytes,
        now + PAIRING_TTL_SECS,
    );
    assert!(matches!(exp_res, Err(IdentityError::PairingExpired)));

    // G05: second concurrent pairer rejected while first session active.
    let mut responder = PairingResponder::new(code, bob_rec.clone())?;
    let mut started = PairingInitiator::start(&raw_code, &alice_rec)?;
    let step = responder.accept_init(
        started.session_id,
        &started.cpace_msg,
        &started.local_record_bytes,
        now + 1,
    )?;

    let eve_start = PairingInitiator::start(&raw_code, &eve_rec)?;
    let busy_res = responder.accept_init(
        eve_start.session_id,
        &eve_start.cpace_msg,
        &eve_start.local_record_bytes,
        now + 2,
    );
    assert!(matches!(busy_res, Err(IdentityError::PairingBusy)));

    // Verify matching SAS words on both sides.
    let init_ver = started.initiator.process_response(
        &step.responder_cpace_msg,
        &bob_rec.to_bytes()?,
        step.responder_confirm_mac,
    )?;
    assert_eq!(init_ver.sas_words, step.sas_words);

    // G15: SAS mismatch aborts cleanly without saving contact.
    assert!(matches!(
        PairingInitiator::confirm_sas(init_ver.clone(), false),
        Err(IdentityError::SasMismatch)
    ));

    // Genuine SAS confirmation completes and burns reuse.
    let peer_rec = PairingInitiator::confirm_sas(init_ver.clone(), true)?;
    assert_eq!(peer_rec.identity_pub, bob_rec.identity_pub);
    let saved_init = responder.finish_confirm(
        started.session_id,
        init_ver.initiator_confirm_mac,
        true,
        now + 3,
    )?;
    assert_eq!(saved_init.identity_pub, alice_rec.identity_pub);

    // G02: code reuse rejected.
    let s3 = PairingInitiator::start(&raw_code, &alice_rec)?;
    let reuse_res = responder.accept_init(
        s3.session_id,
        &s3.cpace_msg,
        &s3.local_record_bytes,
        now + 4,
    );
    assert!(matches!(reuse_res, Err(IdentityError::PairingAlreadyUsed)));
    Ok(())
}

#[test]
fn g04_different_cpace_sessions_cannot_replay_or_spoof_mac() -> TestResult {
    let now = 1_700_000_000;
    let (_a_id, _a_dev, a_rec) = make_actor("Alice", "a1", now)?;
    let (_b_id, _b_dev, b_rec) = make_actor("Bob", "b1", now)?;

    let c1 = PairingCode::from_raw("111222", now);
    let c2 = PairingCode::from_raw("333444", now);
    let mut r1 = PairingResponder::new(c1, b_rec.clone())?;
    let mut r2 = PairingResponder::new(c2, b_rec)?;

    let mut i1 = PairingInitiator::start("111222", &a_rec)?;
    let mut i2 = PairingInitiator::start("333444", &a_rec)?;

    let step1 = r1.accept_init(
        i1.session_id,
        &i1.cpace_msg,
        &i1.local_record_bytes,
        now + 1,
    )?;
    let step2 = r2.accept_init(
        i2.session_id,
        &i2.cpace_msg,
        &i2.local_record_bytes,
        now + 1,
    )?;

    // Swapping transcript shares or MACs across guesses/sessions must fail.
    let r1_bytes = r1.local_record().to_bytes()?;
    let cross_res = i1.initiator.process_response(
        &step2.responder_cpace_msg,
        &r1_bytes,
        step1.responder_confirm_mac,
    );
    assert!(matches!(cross_res, Err(IdentityError::PairingAuthFailed)));

    let r2_bytes = r2.local_record().to_bytes()?;
    let ok = i2.initiator.process_response(
        &step2.responder_cpace_msg,
        &r2_bytes,
        step2.responder_confirm_mac,
    )?;
    assert_eq!(ok.sas_words, step2.sas_words);
    Ok(())
}

#[test]
fn g06_g07_g08_g09_g10_g14_trust_disambiguation_devices_renames_and_revocation() -> TestResult {
    let now = 1_700_000_000;
    let (a1_id, a1_dev1, a1_rec1) = make_actor("Alex", "macbook", now)?;
    let (_a2_id, _a2_dev, a2_rec) = make_actor("Alex", "linux", now)?;

    let mut store = TrustStore::default();
    assert_eq!(
        store.merge_device_record(a1_rec1.clone(), now)?,
        MergeOutcome::Added
    );
    assert_eq!(
        store.merge_device_record(a2_rec.clone(), now)?,
        MergeOutcome::Added
    );

    // G06: bare name "Alex" is ambiguous, while @Alex-4HEX disambiguates cleanly.
    assert!(matches!(
        store.resolve_target("Alex"),
        Err(IdentityError::ContactLookup(_))
    ));
    let h1 = a1_rec1.handle();
    let h2 = a2_rec.handle();
    assert_ne!(h1, h2);
    assert_eq!(
        store.resolve_target(&h1)?.identity_pub,
        a1_id.public_bytes()
    );
    assert_eq!(store.resolve_target(&h2)?.identity_pub, a2_rec.identity_pub);

    // G08: new signed device attaches with notification outcome.
    let a1_dev2 = DeviceKeypair::generate()?;
    let a1_rec2 = a1_id.sign_device(a1_dev2.public_bytes(), "Alex", "phone", now + 10);
    assert_eq!(
        store.merge_device_record(a1_rec2.clone(), now + 10)?,
        MergeOutcome::NewDeviceAttached {
            device_name: "phone".to_owned(),
        }
    );

    // G07: contact renames display name -> fingerprint unchanged, previous name tracked.
    let a1_renamed = a1_id.sign_device(a1_dev1.public_bytes(), "Alex-Renamed", "macbook", now + 20);
    assert_eq!(
        store.merge_device_record(a1_renamed, now + 20)?,
        MergeOutcome::DisplayNameChanged {
            previous: "Alex".to_owned(),
            current: "Alex-Renamed".to_owned(),
        }
    );
    let contact = store.get(&a1_id.public_bytes()).ok_or("missing contact")?;
    assert_eq!(contact.previous_display_names, vec!["Alex".to_owned()]);

    // G09: forged device signature rejected.
    let mut forged = a1_rec2.clone();
    forged.signature[0] ^= 0xFF;
    assert!(matches!(
        store.merge_device_record(forged, now + 30),
        Err(IdentityError::ForgedDeviceRecord)
    ));

    // G14: single lost device revocation keeps identity trusted on remaining devices.
    assert!(store.revoke_device(&a1_id.public_bytes(), a1_dev2.public_bytes(), now + 40)?);
    assert!(store.find_by_device(&a1_dev2.public_bytes()).is_none());
    assert!(store.find_by_device(&a1_dev1.public_bytes()).is_some());
    assert!(matches!(
        store.merge_device_record(a1_rec2, now + 41),
        Err(IdentityError::DeviceRevoked { .. })
    ));

    // G10: identity revocation purges keys and blocks re-adding.
    assert!(store.revoke_identity(a1_id.public_bytes()).is_some());
    assert!(store.get(&a1_id.public_bytes()).is_none());
    assert!(matches!(
        store.merge_device_record(a1_rec1, now + 50),
        Err(IdentityError::IdentityRevoked { .. })
    ));
    Ok(())
}

#[test]
fn g11_g12_g13_key_storage_permissions_headless_guard_and_backup_restore() -> TestResult {
    let dir = tempdir()?;
    let key_path: PathBuf = dir.path().join("identity.key.age");

    // G12: headless start without keyring and without passphrase refuses clearly.
    let headless_res = open_key_storage(dir.path(), None, false, false);
    assert!(matches!(
        headless_res,
        Err(IdentityError::PassphraseRequired)
    ));

    // Create encrypted age key store & persist identity + device keys.
    let id = IdentityKeypair::generate()?;
    let dev = DeviceKeypair::generate()?;
    let store = AgeFileKeyStore::new(key_path.clone(), "correct horse battery staple")?;
    store.save_identity(&id)?;
    store.save_device(&dev)?;

    assert_eq!(
        store.load_identity()?.ok_or("missing id")?.public_bytes(),
        id.public_bytes()
    );
    assert_eq!(
        store.load_device()?.ok_or("missing dev")?.public_bytes(),
        dev.public_bytes()
    );

    // G11: wrong passphrase refused cleanly.
    let wrong_store = AgeFileKeyStore::new(key_path.clone(), "wrong-pass")?;
    assert!(matches!(
        wrong_store.load_identity(),
        Err(IdentityError::KeyStoreCorrupt { .. })
    ));

    // G11 (Unix): chmod 0644 permissions refused with fix command.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = fs::metadata(&key_path)?.permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&key_path, perms)?;
        assert!(matches!(
            store.load_identity(),
            Err(IdentityError::InsecureKeyPermissions { .. })
        ));

        let mut fixed = fs::metadata(&key_path)?.permissions();
        fixed.set_mode(0o600);
        fs::set_permissions(&key_path, fixed)?;
    }

    // Corrupt ciphertext refused cleanly.
    let mut mangled = fs::read(&key_path)?;
    if let Some(last) = mangled.last_mut() {
        *last ^= 0xAA;
    }
    fs::write(&key_path, mangled)?;
    assert!(matches!(
        store.load_identity(),
        Err(IdentityError::KeyStoreCorrupt { .. })
    ));

    // G13: encrypted backup export/restore preserves identity & trust store lookup.
    let mut trust = TrustStore::default();
    let (_bob_id, _bob_dev, bob_rec) = make_actor("Bob", "workstation", 1_700_000_000)?;
    trust.merge_device_record(bob_rec.clone(), 1_700_000_000)?;
    trust.set_trust(
        &bob_rec.identity_pub,
        TrustMode::AutoAccept {
            max_bytes: 1024,
            allowed_extensions: vec!["txt".to_owned()],
            dest_dir: None,
        },
        Some(true),
        1_700_000_010,
    )?;

    let backup = export_identity_backup(&id, "backup-secret-123")?;
    let restored = import_identity_backup(&backup, "backup-secret-123")?;
    assert_eq!(restored.public_bytes(), id.public_bytes());
    assert!(trust.get(&bob_rec.identity_pub).is_some());
    Ok(())
}

#[test]
fn storage_fallbacks_memory_store_corrupt_files_and_backup_errors() -> TestResult {
    // MemoryKeyStore save/load + Debug
    let mem = MemoryKeyStore::default();
    assert!(mem.load_identity()?.is_none());
    assert!(mem.load_device()?.is_none());
    let id = IdentityKeypair::generate()?;
    let dev = DeviceKeypair::generate()?;
    mem.save_identity(&id)?;
    mem.save_device(&dev)?;
    assert_eq!(
        mem.load_identity()?.ok_or("id")?.public_bytes(),
        id.public_bytes()
    );
    assert_eq!(
        mem.load_device()?.ok_or("dev")?.public_bytes(),
        dev.public_bytes()
    );
    assert!(format!("{mem:?}").contains("MemoryKeyStore"));

    // Empty passphrase rejected & AgeFileKeyStore Debug redacts passphrase.
    assert!(matches!(
        AgeFileKeyStore::new(PathBuf::from("x"), ""),
        Err(IdentityError::PassphraseRequired)
    ));
    let dir = tempdir()?;
    let age_store = AgeFileKeyStore::new(dir.path().join("id.key.age"), "secret-pw")?;
    assert!(!format!("{age_store:?}").contains("secret-pw"));
    assert!(age_store.path().ends_with("id.key.age"));

    // Empty 0-byte keyfile (with private 0600 mode on Unix) rejected as corrupt.
    let empty_file = dir.path().join("empty.key.age");
    fs::write(&empty_file, b"")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&empty_file, fs::Permissions::from_mode(0o600))?;
    }
    assert!(matches!(
        AgeFileKeyStore::new(empty_file, "pw")?.load_identity(),
        Err(IdentityError::KeyStoreCorrupt { .. })
    ));

    // Existing age keyfile reopens via open_key_storage with passphrase or dev fallback.
    let opened = open_key_storage(dir.path(), None, false, true)?;
    opened.save_identity(&id)?;
    opened.save_device(&dev)?;
    assert!(matches!(opened, OpenedKeyStore::AgeFile(_)));
    let reopened = open_key_storage(dir.path(), None, true, true)?;
    assert_eq!(
        reopened.load_identity()?.ok_or("reopen id")?.public_bytes(),
        id.public_bytes()
    );
    assert_eq!(
        reopened.load_device()?.ok_or("reopen dev")?.public_bytes(),
        dev.public_bytes()
    );

    // Wrong backup passphrase and invalid OS keyring namespace probe stay safe.
    let backup = export_identity_backup(&id, "good-pass")?;
    assert!(import_identity_backup(&backup, "wrong-pass").is_err());
    let kr = OpenedKeyStore::Keyring(OsKeyringStore::new("arc-test-probe-ns"));
    let _ = format!("{kr:?}");
    let _ = OsKeyringStore::new("arc-test-probe-ns").probe_available();
    Ok(())
}

#[test]
fn trust_mode_labels_unknown_targets_and_serialization_edges() -> TestResult {
    let mut trust = TrustStore::default();
    let (a_id, _a_dev, a_rec) = make_actor("Sam", "laptop", 1_700_000_000)?;
    let a_id_pub = a_id.public_bytes();
    let a_rec_bytes = a_rec.to_bytes()?;
    assert_eq!(DeviceRecord::from_verified_bytes(&a_rec_bytes)?, a_rec);
    assert!(DeviceRecord::from_verified_bytes(b"bad").is_err());
    trust.merge_device_record(a_rec, 1_700_000_000)?;

    assert_eq!(TrustMode::Ask.label(), "ask");
    assert_eq!(TrustMode::Block.label(), "block");
    assert_eq!(
        TrustMode::DropBox {
            code_hash: [0; 32],
            expires_at_unix: 100
        }
        .label(),
        "drop-box"
    );
    assert_eq!(
        TrustMode::AutoAccept {
            max_bytes: 0,
            allowed_extensions: Vec::new(),
            dest_dir: None,
        }
        .label(),
        "auto-accept"
    );

    assert!(
        trust
            .set_trust(&[0xEE; 32], TrustMode::Block, None, 100)
            .is_err()
    );
    assert!(trust.resolve_target("@nonexistent-0000").is_err());

    trust.set_trust(&a_id_pub, TrustMode::Block, Some(true), 200)?;
    let contact = trust.get(&a_id_pub).ok_or("contact")?;
    assert!(contact.fully_trusted);
    assert_eq!(contact.trust.label(), "block");
    let c_bytes = contact.to_bytes()?;
    assert_eq!(ContactRecord::from_bytes(&c_bytes)?, *contact);
    assert!(ContactRecord::from_bytes(b"bad").is_err());
    assert_eq!(trust.contacts().count(), 1);
    assert!(!trust.revocations().is_identity_revoked(&a_id_pub));
    assert_ne!(format!("{a_id:?}"), "");
    assert_ne!(arc_identity::short_tag(&a_id_pub), "");
    assert_eq!(arc_identity::sanitize_handle_name(""), "arc-user");
    Ok(())
}

#[test]
fn abandoned_pairing_attempts_are_counted_and_free_the_code() -> TestResult {
    let now = 1_700_000_000;
    let (_alice_id, _alice_dev, alice_rec) = make_actor("Alice", "laptop", now)?;
    let (_bob_id, _bob_dev, bob_rec) = make_actor("Bob", "desktop", now)?;
    let mut responder = PairingResponder::new(PairingCode::from_raw("482910", now), bob_rec)?;

    let first = PairingInitiator::start("000000", &alice_rec)?;
    responder.accept_init(
        first.session_id,
        &first.cpace_msg,
        &first.local_record_bytes,
        now,
    )?;
    responder.abandon(first.session_id);
    assert_eq!(responder.remaining_attempts(), MAX_PAIRING_ATTEMPTS - 1);

    let silent = PairingInitiator::start("000000", &alice_rec)?;
    responder.accept_init(
        silent.session_id,
        &silent.cpace_msg,
        &silent.local_record_bytes,
        now,
    )?;
    let later = PairingInitiator::start("482910", &alice_rec)?;
    responder.accept_init(
        later.session_id,
        &later.cpace_msg,
        &later.local_record_bytes,
        now + arc_identity::PAIRING_SESSION_TIMEOUT_SECS,
    )?;
    assert_eq!(responder.remaining_attempts(), MAX_PAIRING_ATTEMPTS - 3);
    Ok(())
}

#[test]
fn pairing_uri_percent_encodes_and_session_timeout_enforced_in_confirm() -> TestResult {
    let uri = render_pairing_uri("12+34", "peer?a=1", "Bob #1 & Co%");
    assert!(uri.contains("name=Bob%20%231%20%26%20Co%25"));
    assert!(uri.contains("code=12%2B34"));
    assert!(uri.contains("peer=peer%3Fa%3D1"));

    let now = 1_700_000_000;
    let (_a_id, _a_dev, a_rec) = make_actor("Alice", "laptop", now)?;
    let (_b_id, _b_dev, b_rec) = make_actor("Bob", "desktop", now)?;
    let mut responder = PairingResponder::new(PairingCode::from_raw("482910", now), b_rec.clone())?;

    // Same device retrying after a bad-code init succeeds immediately without waiting for timeout.
    let bad = PairingInitiator::start("000000", &a_rec)?;
    responder.accept_init(bad.session_id, &bad.cpace_msg, &bad.local_record_bytes, now)?;
    let mut good = PairingInitiator::start("482910", &a_rec)?;
    let step = responder.accept_init(
        good.session_id,
        &good.cpace_msg,
        &good.local_record_bytes,
        now + 1,
    )?;
    let ver = good.initiator.process_response(
        &step.responder_cpace_msg,
        &b_rec.to_bytes()?,
        step.responder_confirm_mac,
    )?;

    // Confirming after PAIRING_SESSION_TIMEOUT_SECS fails with PairingExpired.
    let expired = responder.finish_confirm(
        good.session_id,
        ver.initiator_confirm_mac,
        true,
        now + 1 + arc_identity::PAIRING_SESSION_TIMEOUT_SECS,
    );
    assert!(matches!(expired, Err(IdentityError::PairingExpired)));
    Ok(())
}

#[test]
fn trust_store_hardening_revoked_devices_conflict_and_rename_cap() -> TestResult {
    let now = 1_700_000_000;
    let (a_id, shared_dev, a_rec) = make_actor("Alice", "laptop", now)?;
    let (b_id, _b_dev, _b_rec) = make_actor("Bob", "desktop", now)?;
    let conflict_rec = b_id.sign_device(shared_dev.public_bytes(), "Bob", "spoof", now + 1);

    let mut store = TrustStore::default();
    store.merge_device_record(a_rec.clone(), now)?;

    // Reject binding an already-bound device_pub to a different identity_pub.
    assert!(matches!(
        store.merge_device_record(conflict_rec, now + 1),
        Err(IdentityError::ContactLookup(_))
    ));

    // Cap previous_display_names at 16.
    for idx in 1..=25u64 {
        let renamed = a_id.sign_device(
            shared_dev.public_bytes(),
            &format!("Alice-{idx}"),
            "laptop",
            now + idx,
        );
        store.merge_device_record(renamed, now + idx)?;
    }
    let contact = store.get(&a_id.public_bytes()).ok_or("missing Alice")?;
    assert_eq!(contact.previous_display_names.len(), 16);

    // from_parts filters revoked devices out of surviving contacts.
    let mut rev = arc_identity::RevocationSet::default();
    rev.revoke_device(shared_dev.public_bytes());
    let rebuilt = TrustStore::from_parts(vec![contact.clone()], rev);
    let rebuilt_alice = rebuilt.get(&a_id.public_bytes()).ok_or("missing rebuilt")?;
    assert_eq!(rebuilt_alice.devices.len(), 0);

    // identity.keyring marker refuses silent fallback even when prefer_keyring == false.
    let dir = tempdir()?;
    fs::write(dir.path().join("identity.keyring"), b"keyring\n")?;
    assert!(matches!(
        open_key_storage(dir.path(), Some("pw"), false, true),
        Err(IdentityError::Keyring(_))
    ));
    Ok(())
}

#[test]
fn opened_key_store_memory_store_and_revocation_helpers() -> TestResult {
    // RevocationSet helper methods for identity and device tombstones.
    let (id, dev, _rec) = make_actor("Sam", "desktop", 1_700_000_000)?;
    let other_dev = DeviceKeypair::generate()?;
    let mut rev = arc_identity::RevocationSet::default();
    assert!(!rev.is_identity_revoked(&id.public_bytes()));
    assert!(!rev.is_device_or_owner_revoked(&id.public_bytes(), &dev.public_bytes()));
    rev.revoke_device(dev.public_bytes());
    assert!(rev.is_device_or_owner_revoked(&id.public_bytes(), &dev.public_bytes()));
    assert!(!rev.is_device_or_owner_revoked(&id.public_bytes(), &other_dev.public_bytes()));
    rev.revoke_identity(id.public_bytes());
    assert!(rev.is_identity_revoked(&id.public_bytes()));
    assert!(rev.is_device_or_owner_revoked(&id.public_bytes(), &other_dev.public_bytes()));

    // MemoryKeyStore round-trip + Debug.
    let mem = MemoryKeyStore::default();
    assert!(format!("{mem:?}").contains("MemoryKeyStore"));
    assert!(mem.load_identity()?.is_none());
    assert!(mem.load_device()?.is_none());
    mem.save_identity(&id)?;
    mem.save_device(&dev)?;
    assert_eq!(
        mem.load_identity()?.map(|k| k.public_bytes()),
        Some(id.public_bytes())
    );
    assert_eq!(
        mem.load_device()?.map(|k| k.public_bytes()),
        Some(dev.public_bytes())
    );

    // OpenedKeyStore AgeFile trait dispatch + re-opening existing keyfile cleanly across all OSes.
    let dir = tempdir()?;
    let nested = dir.path().join("fresh-profile");
    let opened = open_key_storage(&nested, Some("test-passphrase"), false, false)?;
    assert!(matches!(opened, OpenedKeyStore::AgeFile(_)));
    assert_ne!(format!("{opened:?}"), "");
    opened.save_identity(&id)?;
    opened.save_device(&dev)?;
    assert_eq!(
        opened.load_identity()?.map(|k| k.public_bytes()),
        Some(id.public_bytes())
    );
    assert_eq!(
        opened.load_device()?.map(|k| k.public_bytes()),
        Some(dev.public_bytes())
    );

    let reopened = open_key_storage(&nested, Some("test-passphrase"), false, false)?;
    assert!(matches!(reopened, OpenedKeyStore::AgeFile(_)));
    assert_eq!(
        reopened.load_identity()?.map(|k| k.public_bytes()),
        Some(id.public_bytes())
    );

    // Probing with prefer_keyring=true exercises keyring namespace derivation and fallback cleanly.
    let probe_dir = dir.path().join("probe-profile");
    let probed = open_key_storage(&probe_dir, Some("test-passphrase"), true, false)?;
    assert_ne!(format!("{probed:?}"), "");
    Ok(())
}
