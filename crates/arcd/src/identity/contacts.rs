//! Listing, resolving, trusting and revoking contacts.

use super::DaemonIdentityManager;
use anyhow::{anyhow, bail};
use arc_core::{EndpointId, encode_hex, parse_endpoint_id};
use arc_identity::{ContactRecord, TrustMode};
use arc_ipc::{
    ContactRevokeParams, ContactRevokeResult, ContactSummary, ContactTrustParams,
    ContactsListResult,
};
use arc_storage::ArcStore;

/// Target endpoints resolved from `@handle`, fingerprint, or raw 64-hex ID.
#[derive(Debug, Clone)]
pub struct ResolvedTarget {
    /// Owning identity public key when target matched a paired contact.
    pub identity_pub: Option<[u8; 32]>,
    /// Candidate destination device endpoint IDs.
    pub endpoints: Vec<EndpointId>,
}

fn contact_summary(contact: &ContactRecord) -> ContactSummary {
    ContactSummary {
        handle: contact.handle(),
        fingerprint: contact.fingerprint(),
        display_name: contact.display_name.clone(),
        previous_display_names: contact.previous_display_names.clone(),
        trust_mode: contact.trust.label().to_owned(),
        fully_trusted: contact.fully_trusted,
        device_count: u64::try_from(contact.devices.len()).unwrap_or(u64::MAX),
        device_endpoints: contact
            .devices
            .iter()
            .map(|d| encode_hex(&d.device_pub))
            .collect(),
    }
}

impl DaemonIdentityManager {
    /// Lists all active paired contacts (`contacts.list`).
    #[must_use]
    pub fn list_contacts(&self) -> ContactsListResult {
        let guard = self.lock();
        let contacts = guard.trust.contacts().map(contact_summary).collect();
        ContactsListResult { contacts }
    }

    /// Lists paired contacts eligible for presence probing (excludes `TrustMode::Block`).
    #[must_use]
    pub fn list_probeable_contacts(&self) -> Vec<ContactSummary> {
        let guard = self.lock();
        guard
            .trust
            .contacts()
            .filter(|c| !matches!(c.trust, TrustMode::Block))
            .map(contact_summary)
            .collect()
    }

    /// Returns `true` if `endpoint` is a device of a paired contact that is not blocked or revoked.
    #[must_use]
    pub fn is_trusted_contact(&self, endpoint: &EndpointId) -> bool {
        let guard = self.lock();
        guard.trust.contacts().any(|c| {
            !matches!(c.trust, TrustMode::Block)
                && c.devices.iter().any(|d| d.device_pub == *endpoint)
                && !guard
                    .trust
                    .revocations()
                    .is_device_or_owner_revoked(&c.identity_pub, endpoint)
        })
    }

    /// Resolves `send --to <target>` either as a paired contact (`@handle` / fingerprint) or raw 64-hex `EndpointId`.
    pub fn resolve_send_target(&self, raw_target: &str) -> anyhow::Result<ResolvedTarget> {
        let guard = self.lock();
        if let Ok(contact) = guard.trust.resolve_target(raw_target) {
            let endpoints: Vec<EndpointId> = contact
                .devices
                .iter()
                .filter(|d| {
                    !guard
                        .trust
                        .revocations()
                        .is_device_or_owner_revoked(&contact.identity_pub, &d.device_pub)
                })
                .map(|d| d.device_pub)
                .collect();
            if endpoints.is_empty() {
                bail!("contact `{}` has no active devices", contact.handle());
            }
            return Ok(ResolvedTarget {
                identity_pub: Some(contact.identity_pub),
                endpoints,
            });
        }
        if let Ok(ep) = parse_endpoint_id(raw_target) {
            if guard.trust.revocations().revoked_devices.contains(&ep)
                || guard.trust.revocations().revoked_identities.contains(&ep)
            {
                bail!("target peer/device is revoked");
            }
            return Ok(ResolvedTarget {
                identity_pub: None,
                endpoints: vec![ep],
            });
        }
        Err(anyhow!("unknown peer or contact `{raw_target}`"))
    }

    /// Updates trust policy for a paired contact (`contacts.trust`).
    pub fn update_contact_trust(
        &self,
        store: &ArcStore,
        params: &ContactTrustParams,
        now_unix: u64,
    ) -> anyhow::Result<ContactSummary> {
        let mut guard = self.lock();
        let identity_pub = guard.trust.resolve_target(&params.target)?.identity_pub;
        let trust = match params.mode.as_str() {
            "ask" => TrustMode::Ask,
            "block" => TrustMode::Block,
            "auto-accept" => TrustMode::AutoAccept {
                max_bytes: params
                    .max_bytes
                    .unwrap_or(arc_identity::DEFAULT_AUTO_ACCEPT_MAX_BYTES),
                allowed_extensions: params.allowed_extensions.clone().unwrap_or_default(),
                dest_dir: params.dest_dir.clone(),
            },
            other => bail!("invalid trust mode `{other}` (expected ask|auto-accept|block)"),
        };
        let updated =
            guard
                .trust
                .set_trust(&identity_pub, trust, params.fully_trusted, now_unix)?;
        store.upsert_contact_blob(&updated.identity_pub, &updated.to_bytes()?)?;
        Ok(contact_summary(&updated))
    }

    /// Revokes either a single lost device (`G14`) or an entire contact identity (`G10`, `F05`).
    pub fn revoke_contact(
        &self,
        store: &ArcStore,
        params: &ContactRevokeParams,
        now_unix: u64,
    ) -> anyhow::Result<(ContactRevokeResult, Vec<EndpointId>)> {
        let mut guard = self.lock();
        let identity_pub = guard.trust.resolve_target(&params.target)?.identity_pub;

        if let Some(dev_hex) = params.device_pub.as_deref() {
            let dev_pub =
                parse_endpoint_id(dev_hex).map_err(|e| anyhow!("invalid devicePub: {e}"))?;
            let removed = guard
                .trust
                .revoke_device(&identity_pub, dev_pub, now_unix)?;
            store.add_revoked_device(&dev_pub)?;
            if let Some(contact) = guard.trust.get(&identity_pub) {
                store.upsert_contact_blob(&identity_pub, &contact.to_bytes()?)?;
            }
            return Ok((
                ContactRevokeResult {
                    revoked: removed,
                    aborted_transfers: 0,
                },
                if removed { vec![dev_pub] } else { Vec::new() },
            ));
        }

        let removed = guard.trust.revoke_identity(identity_pub);
        store.add_revoked_identity(&identity_pub)?;
        let _ = store.remove_contact_blob(&identity_pub)?;
        let _ = guard
            .outbox
            .cancel_for_identity(&identity_pub, Some(store))?;

        let mut purged_endpoints = Vec::new();
        if let Some(c) = removed {
            for d in &c.devices {
                store.add_revoked_device(&d.device_pub)?;
                purged_endpoints.push(d.device_pub);
            }
        }
        Ok((
            ContactRevokeResult {
                revoked: !purged_endpoints.is_empty(),
                aborted_transfers: 0,
            },
            purged_endpoints,
        ))
    }
}
