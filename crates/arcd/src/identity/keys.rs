//! Loading keys, contacts and the outbox at startup, and reporting who we are.

use super::{DaemonIdentityManager, IdentityInner};
use anyhow::Context;
use arc_core::{Clock, OutboxQueue, PolicyConfig, SystemClock, UnknownRateLimiter};
use arc_identity::{
    ContactRecord, DeviceKeypair, IdentityKeypair, KeyStorage, RevocationSet, TrustStore,
    fingerprint_hex, open_key_storage,
};
use arc_ipc::WhoamiResult;
use arc_safety::sanitize_display;
use arc_storage::ArcStore;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tracing::{info, warn};

impl DaemonIdentityManager {
    /// Initializes persistent identity + device keys, loads contacts/revocations/outbox from `ArcStore`.
    pub fn load_or_init(data_dir: &Path, store: &ArcStore) -> anyhow::Result<Self> {
        let passphrase = std::env::var("ARC_KEY_PASSPHRASE")
            .ok()
            .filter(|s| !s.is_empty());
        let insecure_dev_key = std::env::var("ARC_INSECURE_DEV_KEY").as_deref() == Ok("1");
        let keystore = open_key_storage(data_dir, passphrase.as_deref(), true, insecure_dev_key)
            .context("failed to unlock Arc identity key storage")?;

        let now_unix = SystemClock.now_unix();
        let display_name = std::env::var("ARC_DISPLAY_NAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("USER").ok().filter(|s| !s.trim().is_empty()))
            .or_else(|| {
                std::env::var("USERNAME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "arc".to_owned());
        let device_name = std::env::var("HOSTNAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("COMPUTERNAME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "device".to_owned());

        let identity = if let Some(existing) = keystore.load_identity()? {
            existing
        } else {
            let fresh = IdentityKeypair::generate()?;
            keystore.save_identity(&fresh)?;
            fresh
        };

        let device = if let Some(existing) = keystore.load_device()? {
            existing
        } else {
            let fresh = DeviceKeypair::generate()?;
            keystore.save_device(&fresh)?;
            fresh
        };

        let local_record =
            identity.sign_device(device.public_bytes(), &display_name, &device_name, now_unix);

        let mut contacts = Vec::new();
        for (_k, blob) in store.list_contact_blobs()? {
            match ContactRecord::from_bytes(&blob) {
                Ok(rec) => contacts.push(rec),
                Err(err) => warn!(error = %err, "ignoring corrupt contact blob in ArcStore"),
            }
        }

        let mut revocations = RevocationSet::default();
        for id_key in store.list_revoked_identities()? {
            revocations.revoke_identity(id_key);
        }
        for dev_key in store.list_revoked_devices()? {
            revocations.revoke_device(dev_key);
        }

        let trust = TrustStore::from_parts(contacts, revocations);
        let outbox = OutboxQueue::load_from_store(store, now_unix)?;

        info!(
            handle = %local_record.handle(),
            contacts = trust.contacts().count(),
            outbox_queued = outbox.len(),
            "initialized daemon identity"
        );

        Ok(Self {
            inner: Arc::new(Mutex::new(IdentityInner {
                identity,
                device,
                local_record,
                display_name: sanitize_display(&display_name, 32),
                device_name: sanitize_display(&device_name, 32),
                trust,
                policy_config: PolicyConfig::default(),
                unknown_limiter: UnknownRateLimiter::default(),
                outbox,
                responder: None,
                responder_expires_at_unix: 0,
                host_pairing: None,
                host_auto_confirm: false,
                pending_initiators: HashMap::new(),
                waiters: HashMap::new(),
            })),
        })
    }

    /// Returns the 32-byte Ed25519 secret key matching [`Self::device_public_bytes`] so `IrohTransport`
    /// advertises the exact signed device key as its QUIC endpoint identity.
    #[must_use]
    pub fn device_secret_bytes(&self) -> [u8; 32] {
        let guard = self.lock();
        *guard.device.secret_bytes()
    }

    /// Returns the public identity summary for `"identity.whoami"`.
    #[must_use]
    pub fn whoami(&self, endpoint_id_hex: &str, listen_addrs: Vec<String>) -> WhoamiResult {
        let guard = self.lock();
        let id_pub = guard.identity.public_bytes();
        WhoamiResult {
            identity_fingerprint: fingerprint_hex(&id_pub),
            short_tag: guard.identity.short_tag(),
            handle: guard.local_record.handle(),
            display_name: guard.display_name.clone(),
            device_name: guard.device_name.clone(),
            endpoint_id: endpoint_id_hex.to_owned(),
            listen_addrs,
            contact_count: u64::try_from(guard.trust.contacts().count()).unwrap_or(u64::MAX),
        }
    }
}
