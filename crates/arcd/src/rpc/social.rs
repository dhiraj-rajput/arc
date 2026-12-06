//! Identity, pairing, contacts and offers RPC handlers.

use super::core_error_response;
use arc_ipc::PairChangedEvent;

use super::{
    Arc, Clock, ContactRevokeParams, ContactTrustParams, DaemonContext, GetResult, JsonRpcId,
    NotificationAction, OfferRespondParams, OffersListResult, PairConfirmParams, PairJoinParams,
    PairStartParams, PathBuf, RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS, SystemClock,
    accept_offer_and_quarantine, err_response, ok_response, parse_hex_16,
    resolve_default_downloads_dir,
};

pub(super) fn handle_whoami(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    let addrs = ctx
        .transport
        .local_socket_addrs()
        .into_iter()
        .map(|a| a.to_string())
        .collect();
    ok_response(
        id,
        ctx.identity.whoami(&ctx.transport.endpoint_id_hex(), addrs),
    )
}

pub(super) fn handle_pair_status(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    ok_response(id, ctx.identity.pairing_status())
}

pub(super) fn handle_pair_start(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: PairStartParams = if params.is_null() {
        PairStartParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return err_response(
                    Some(id),
                    RPC_INVALID_PARAMS,
                    &format!("invalid pair.start params: {err}"),
                );
            }
        }
    };

    let addrs = ctx
        .transport
        .local_socket_addrs()
        .into_iter()
        .map(|a| a.to_string())
        .collect();
    let now = SystemClock.now_unix();
    match ctx.identity.start_pairing(
        parsed.display_name.as_deref(),
        parsed.auto_confirm_sas == Some(true),
        &ctx.transport.endpoint_id_hex(),
        addrs,
        now,
    ) {
        Ok(res) => ok_response(id, res),
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

pub(super) async fn handle_pair_join(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: PairJoinParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid pair.join params: {err}"),
            );
        }
    };
    let now = SystemClock.now_unix();
    match ctx
        .identity
        .join_pairing(&ctx.transport, &ctx.store, parsed, now)
        .await
    {
        Ok(res) => {
            ctx.engine.events().emit_pair_changed(PairChangedEvent {
                role: "joiner".to_owned(),
                status: res.status.clone(),
                session_id: Some(res.session_id.clone()),
                peer_handle: Some(res.peer_handle.clone()),
                peer_fingerprint: Some(res.peer_fingerprint.clone()),
                sas_words: res.sas_words.clone(),
            });
            ok_response(id, res)
        }
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

pub(super) async fn handle_pair_confirm(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: PairConfirmParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid pair.confirm params: {err}"),
            );
        }
    };
    let now = SystemClock.now_unix();
    let session_id = parsed.session_id.clone();
    match ctx
        .identity
        .confirm_pairing(&ctx.transport, &ctx.store, parsed, now)
        .await
    {
        Ok(res) => {
            ctx.engine.events().emit_pair_changed(PairChangedEvent {
                role: "joiner".to_owned(),
                status: if res.saved { "paired" } else { "aborted" }.to_owned(),
                session_id: Some(session_id),
                peer_handle: res.peer_handle.clone(),
                peer_fingerprint: None,
                sas_words: Vec::new(),
            });
            ok_response(id, res)
        }
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}

pub(super) fn handle_contacts_list(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    ok_response(id, ctx.identity.list_contacts())
}

pub(super) fn handle_contacts_trust(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ContactTrustParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid contacts.trust params: {err}"),
            );
        }
    };
    let now = SystemClock.now_unix();
    match ctx.identity.update_contact_trust(&ctx.store, &parsed, now) {
        Ok(summary) => ok_response(id, summary),
        Err(err) => err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
    }
}

pub(super) fn handle_contacts_revoke(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ContactRevokeParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid contacts.revoke params: {err}"),
            );
        }
    };
    let now = SystemClock.now_unix();
    match ctx.identity.revoke_contact(&ctx.store, &parsed, now) {
        Ok((mut res, purged_endpoints)) => {
            let aborted = ctx.engine.revoke_peer_abort_active(&purged_endpoints);
            res.aborted_transfers = u64::try_from(aborted.len()).unwrap_or(u64::MAX);
            ok_response(id, res)
        }
        Err(err) => err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
    }
}

pub(super) fn handle_offers_list(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    let offers = ctx
        .engine
        .pending_offers()
        .iter()
        .map(|rec| ctx.identity.format_offer_item(rec))
        .collect();
    ok_response(id, OffersListResult { offers })
}

pub(super) async fn handle_offers_accept(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: OfferRespondParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid offers.accept params: {err}"),
            );
        }
    };
    let offer_id = match parse_hex_16(&parsed.offer_id) {
        Ok(oid) => oid,
        Err(err) => return err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
    };
    let out_dir = parsed.out_dir.map_or_else(
        || resolve_default_downloads_dir(&ctx.data_dir),
        PathBuf::from,
    );
    let _guard = ctx.enter_transfer();
    match accept_offer_and_quarantine(ctx, offer_id, out_dir, parsed.selection, None).await {
        Ok(outcome) => ok_response(
            id,
            GetResult {
                transfer_id: outcome.transfer_id,
                out_dir: outcome.out_dir.to_string_lossy().into_owned(),
                files_received: outcome.files_received,
                bytes_received: outcome.bytes_received,
            },
        ),
        Err(err) => match err.downcast_ref::<arc_core::CoreError>() {
            Some(core) => core_error_response(id, core),
            None => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
        },
    }
}

pub(super) async fn handle_offers_decline(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: OfferRespondParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid offers.decline params: {err}"),
            );
        }
    };
    let offer_id = match parse_hex_16(&parsed.offer_id) {
        Ok(oid) => oid,
        Err(err) => return err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
    };
    let reason = parsed.reason.unwrap_or_else(|| "declined".to_owned());
    match ctx.engine.decline_offer(offer_id, &reason).await {
        Ok(()) => {
            let _ = ctx
                .notifier
                .resolve_offer_action(NotificationAction::Decline { offer_id })
                .await;
            ok_response(id, serde_json::json!({ "declined": true }))
        }
        Err(err) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
    }
}
