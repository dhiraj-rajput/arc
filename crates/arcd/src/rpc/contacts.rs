//! Contact management and reachability RPC handlers (`contacts.*`).

use std::sync::Arc;
use std::time::Duration;

use arc_core::{Clock, SystemClock, parse_endpoint_id};
use arc_ipc::{
    ContactPresence, ContactRevokeParams, ContactTrustParams, ContactsPresenceParams,
    ContactsPresenceResult, JsonRpcId, RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS,
};
use arc_transport_iroh::RouteKind;
use tokio::task::JoinSet;

use super::{DaemonContext, err_response, ok_response, parse_optional_params, parse_params};

const DEFAULT_PRESENCE_TIMEOUT_SECS: u32 = 3;
const MAX_PRESENCE_TIMEOUT_SECS: u32 = 30;
const MAX_CONCURRENT_PRESENCE_PROBES: usize = 8;

pub(super) fn handle_contacts_list(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    ok_response(id, ctx.identity.list_contacts())
}

pub(super) async fn handle_contacts_trust(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ContactTrustParams = match parse_params(&id, "contacts.trust", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let identity = ctx.identity.clone();
    let store = Arc::clone(&ctx.store);
    let now = SystemClock.now_unix();

    match tokio::task::spawn_blocking(move || identity.update_contact_trust(&store, &parsed, now))
        .await
    {
        Ok(Ok(summary)) => ok_response(id, summary),
        Ok(Err(err)) => err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
        Err(join_err) => err_response(
            Some(id),
            RPC_INTERNAL_ERROR,
            &format!("contacts.trust task failed: {join_err}"),
        ),
    }
}

pub(super) async fn handle_contacts_revoke(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ContactRevokeParams = match parse_params(&id, "contacts.revoke", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let identity = ctx.identity.clone();
    let store = Arc::clone(&ctx.store);
    let now = SystemClock.now_unix();

    match tokio::task::spawn_blocking(move || identity.revoke_contact(&store, &parsed, now)).await {
        Ok(Ok((mut res, purged_endpoints))) => {
            let aborted = ctx.engine.revoke_peer_abort_active(&purged_endpoints);
            res.aborted_transfers = u64::try_from(aborted.len()).unwrap_or(u64::MAX);
            ok_response(id, res)
        }
        Ok(Err(err)) => err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
        Err(join_err) => err_response(
            Some(id),
            RPC_INTERNAL_ERROR,
            &format!("contacts.revoke task failed: {join_err}"),
        ),
    }
}

const fn route_priority(route: RouteKind) -> u8 {
    match route {
        RouteKind::DirectLan => 3,
        RouteKind::DirectInternet => 2,
        RouteKind::Relay => 1,
    }
}

fn is_better_route(candidate: (RouteKind, Option<u32>), current: (RouteKind, Option<u32>)) -> bool {
    let cand_prio = route_priority(candidate.0);
    let curr_prio = route_priority(current.0);
    if cand_prio != curr_prio {
        return cand_prio > curr_prio;
    }
    match (candidate.1, current.1) {
        (Some(new_rtt), Some(old_rtt)) => new_rtt < old_rtt,
        (Some(_), None) => true,
        _ => false,
    }
}

/// Probes non-blocked paired contacts concurrently (bounded) and prefers direct LAN over relay.
/// Presence changes since the last check are broadcast as `"contact.presence"` notifications.
pub(super) async fn handle_contacts_presence(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ContactsPresenceParams =
        match parse_optional_params(&id, "contacts.presence", params) {
            Ok(p) => p,
            Err(resp) => return resp,
        };
    let timeout = Duration::from_secs(u64::from(
        parsed
            .timeout_secs
            .unwrap_or(DEFAULT_PRESENCE_TIMEOUT_SECS)
            .clamp(1, MAX_PRESENCE_TIMEOUT_SECS),
    ));

    let contacts = ctx.identity.list_probeable_contacts();
    let mut answers: Vec<Option<(RouteKind, String, Option<u32>)>> = vec![None; contacts.len()];

    let mut probes = JoinSet::new();
    for (index, contact) in contacts.iter().enumerate() {
        for endpoint in &contact.device_endpoints {
            let Ok(peer) = parse_endpoint_id(endpoint) else {
                continue;
            };
            while probes.len() >= MAX_CONCURRENT_PRESENCE_PROBES {
                if let Some(Ok((idx, Some(path)))) = probes.join_next().await {
                    merge_probe_answer(&mut answers, idx, path);
                }
            }
            let transport = ctx.transport.clone();
            probes.spawn(async move {
                let result = transport.probe_peer_path(peer, timeout).await;
                (index, result.ok())
            });
        }
    }
    while let Some(joined) = probes.join_next().await {
        if let Ok((idx, Some(path))) = joined {
            merge_probe_answer(&mut answers, idx, path);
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
            route: answer.as_ref().map(|(_, label, _)| label.clone()),
            rtt_ms: answer.and_then(|(_, _, rtt)| rtt),
        })
        .collect();
    for entry in &results {
        if ctx.note_presence(&entry.fingerprint, &entry.presence) {
            ctx.engine.events().emit_contact_presence(entry.clone());
        }
    }
    ok_response(id, ContactsPresenceResult { contacts: results })
}

fn merge_probe_answer(
    answers: &mut [Option<(RouteKind, String, Option<u32>)>],
    index: usize,
    path: arc_transport_iroh::PathInfoSnapshot,
) {
    let Some(slot) = answers.get_mut(index) else {
        return;
    };
    let replace = match slot {
        None => true,
        Some((old_route, _, old_rtt)) => {
            is_better_route((path.route, path.rtt_ms), (*old_route, *old_rtt))
        }
    };
    if replace {
        *slot = Some((path.route, path.route_label, path.rtt_ms));
    }
}
