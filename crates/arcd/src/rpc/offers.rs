//! Inbound offer RPC handlers (`offers.list`, `offers.manifest`, `offers.accept`, `offers.decline`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use arc_ipc::{
    GetResult, JsonRpcId, OfferManifestParams, OfferManifestResult, OfferRespondParams,
    OffersListResult, RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS,
};
use arc_notify::NotificationAction;

use super::{
    DaemonContext, accept_offer_and_quarantine, core_error_response, err_response, ok_response,
    parse_params,
};
use crate::env::resolve_default_downloads_dir;
use crate::identity::parse_hex_16;

pub(super) fn handle_offers_list(ctx: &DaemonContext, id: JsonRpcId) -> serde_json::Value {
    let offers = ctx
        .engine
        .pending_offers()
        .iter()
        .map(|rec| ctx.identity.format_offer_item(rec))
        .collect();
    ok_response(id, OffersListResult { offers })
}

const MANIFEST_FETCH_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) async fn handle_offers_manifest(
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
    let mut names = item.top_names;
    let mut names_complete = u64::try_from(names.len()).is_ok_and(|n| n == item.file_count);

    // Phase 8: fetch the full pre-download collection manifest (`HashSeq` + metadata only,
    // zero file payload bytes) when the offer preview truncated the folder listing.
    if !names_complete
        && let Ok(Ok(remote_names)) = tokio::time::timeout(
            MANIFEST_FETCH_TIMEOUT,
            ctx.transport
                .fetch_collection_manifest(rec.peer, rec.summary.root_hash),
        )
        .await
        && !remote_names.is_empty()
    {
        names = remote_names;
        names_complete = true;
    }

    ok_response(
        id,
        OfferManifestResult {
            offer_id: item.offer_id,
            from_label: item.from_label,
            state: item.state,
            file_count: item.file_count,
            total_bytes: item.total_bytes,
            names,
            names_complete,
            note: item.note,
            expires_at_unix: item.expires_at_unix,
        },
    )
}

pub(super) async fn handle_offers_accept(
    ctx: &Arc<DaemonContext>,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: OfferRespondParams = match parse_params(&id, "offers.accept", params) {
        Ok(p) => p,
        Err(resp) => return resp,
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
                dedup_bytes: None,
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
    let parsed: OfferRespondParams = match parse_params(&id, "offers.decline", params) {
        Ok(p) => p,
        Err(resp) => return resp,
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
        Err(err) => core_error_response(id, &err),
    }
}
