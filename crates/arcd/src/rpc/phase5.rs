//! Transfer list, offer manifest, settings and contact presence RPCs for the interactive client.

use std::time::Duration;

use arc_core::{encode_hex, parse_endpoint_id};
use arc_ipc::{
    ConfigGetParams, ConfigGetResult, ConfigSetParams, ConfigSetResult, ContactPresence,
    ContactsPresenceParams, ContactsPresenceResult, JsonRpcId, OfferManifestParams,
    OfferManifestResult, RPC_INVALID_PARAMS, TransferListItem, TransfersListResult,
};
use arc_storage::StorageError;
use tokio::task::JoinSet;

use super::{DaemonContext, err_response, ok_response};
use crate::identity::parse_hex_16;

const MAX_CONFIG_KEY_LEN: usize = 64;
const MAX_CONFIG_VALUE_BYTES: usize = 8 * 1024;
const DEFAULT_PRESENCE_TIMEOUT_SECS: u32 = 3;
const MAX_PRESENCE_TIMEOUT_SECS: u32 = 30;

fn parse_params<T: serde::de::DeserializeOwned>(
    id: &JsonRpcId,
    method: &str,
    params: serde_json::Value,
) -> Result<T, serde_json::Value> {
    serde_json::from_value(params).map_err(|err| {
        err_response(
            Some(id.clone()),
            RPC_INVALID_PARAMS,
            &format!("invalid {method} params: {err}"),
        )
    })
}

pub(super) fn handle_transfers_list(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    let events = ctx.engine.events();
    let mut transfers: Vec<TransferListItem> = ctx
        .engine
        .transfer_snapshots()
        .into_iter()
        .map(|(snap, outbound)| TransferListItem {
            peer: events
                .transfer_peer(&snap.transfer_id)
                .map(|p| encode_hex(&p)),
            transfer_id: snap.transfer_id,
            state: snap.state,
            direction: if outbound { "out" } else { "in" }.to_owned(),
            route: snap.route,
            bytes_transferred: snap.bytes_transferred,
            total_bytes: snap.total_bytes,
            throughput_bps: snap.throughput_bps,
            eta_secs: snap.eta_secs,
            stalled: snap.stalled,
        })
        .collect();
    let running = |state: &str| matches!(state, "transferring" | "verifying" | "paused" | "queued");
    transfers.sort_by(|a, b| {
        running(&b.state)
            .cmp(&running(&a.state))
            .then_with(|| a.transfer_id.cmp(&b.transfer_id))
    });
    ok_response(id, TransfersListResult { transfers })
}

pub(super) fn handle_offers_manifest(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: OfferManifestParams = match parse_params(&id, "offers.manifest", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let Ok(offer_id) = parse_hex_16(&parsed.offer_id) else {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            "offerId must be 32 hex characters",
        );
    };
    let Some(rec) = ctx.engine.get_offer(&offer_id) else {
        return err_response(Some(id), RPC_INVALID_PARAMS, "unknown offer");
    };
    let item = ctx.identity.format_offer_item(&rec);
    let names_complete = u64::try_from(item.top_names.len()).is_ok_and(|n| n == item.file_count);
    ok_response(
        id,
        OfferManifestResult {
            offer_id: item.offer_id,
            from_label: item.from_label,
            state: item.state,
            file_count: item.file_count,
            total_bytes: item.total_bytes,
            names: item.top_names,
            names_complete,
            note: item.note,
            expires_at_unix: item.expires_at_unix,
        },
    )
}

fn valid_config_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_CONFIG_KEY_LEN
        && key.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

pub(super) fn handle_config_get(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ConfigGetParams = match parse_params(&id, "config.get", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if !valid_config_key(&parsed.key) {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            "key must be 1-64 characters from a-z 0-9 . _ -",
        );
    }
    match ctx.store.get_config(&parsed.key) {
        Ok(rec) => ok_response(
            id,
            ConfigGetResult {
                key: parsed.key,
                version: rec.as_ref().map_or(0, |r| r.version),
                value: rec.map(|r| r.value_json),
            },
        ),
        Err(err) => err_response(Some(id), super::RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

pub(super) fn handle_config_set(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ConfigSetParams = match parse_params(&id, "config.set", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if !valid_config_key(&parsed.key) {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            "key must be 1-64 characters from a-z 0-9 . _ -",
        );
    }
    if parsed.value.len() > MAX_CONFIG_VALUE_BYTES
        || serde_json::from_str::<serde_json::Value>(&parsed.value).is_err()
    {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            "value must be valid JSON of at most 8 KiB",
        );
    }
    match ctx
        .store
        .cas_config(&parsed.key, parsed.expected_version, parsed.value)
    {
        Ok(rec) => ok_response(
            id,
            ConfigSetResult {
                key: parsed.key,
                version: rec.version,
            },
        ),
        Err(StorageError::ConfigVersionConflict {
            expected, actual, ..
        }) => err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            &format!(
                "config changed since you read it (expected version {expected}, now {actual})"
            ),
        ),
        Err(err) => err_response(Some(id), super::RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

/// Tries to reach every device of every paired contact and reports who answered. Changes since
/// the last check are also broadcast as `"contact.presence"` notifications.
pub(super) async fn handle_contacts_presence(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ContactsPresenceParams = if params.is_null() {
        ContactsPresenceParams::default()
    } else {
        match parse_params(&id, "contacts.presence", params) {
            Ok(p) => p,
            Err(resp) => return resp,
        }
    };
    let timeout = Duration::from_secs(u64::from(
        parsed
            .timeout_secs
            .unwrap_or(DEFAULT_PRESENCE_TIMEOUT_SECS)
            .clamp(1, MAX_PRESENCE_TIMEOUT_SECS),
    ));

    let contacts = ctx.identity.list_contacts().contacts;
    let mut probes = JoinSet::new();
    for (index, contact) in contacts.iter().enumerate() {
        for endpoint in &contact.device_endpoints {
            let Ok(peer) = parse_endpoint_id(endpoint) else {
                continue;
            };
            let transport = ctx.transport.clone();
            probes.spawn(async move {
                let result = transport.probe_peer_path(peer, timeout).await;
                (index, result.ok())
            });
        }
    }
    let mut answers: Vec<Option<(String, Option<u32>)>> = vec![None; contacts.len()];
    while let Some(joined) = probes.join_next().await {
        let Ok((index, Some(path))) = joined else {
            continue;
        };
        if let Some(slot) = answers.get_mut(index)
            && slot.is_none()
        {
            *slot = Some((path.route_label, path.rtt_ms));
        }
    }

    let results: Vec<ContactPresence> = contacts
        .into_iter()
        .zip(answers)
        .map(|(contact, answer)| ContactPresence {
            handle: contact.handle,
            fingerprint: contact.fingerprint,
            presence: if answer.is_some() {
                "online"
            } else {
                "offline"
            }
            .to_owned(),
            route: answer.as_ref().map(|(route, _)| route.clone()),
            rtt_ms: answer.and_then(|(_, rtt)| rtt),
        })
        .collect();
    for entry in &results {
        if ctx.note_presence(&entry.fingerprint, &entry.presence) {
            ctx.engine.events().emit_contact_presence(entry.clone());
        }
    }
    ok_response(id, ContactsPresenceResult { contacts: results })
}
