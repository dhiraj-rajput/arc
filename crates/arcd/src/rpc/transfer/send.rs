//! `send`, offer delivery and the offline fallback.

use std::path::PathBuf;

use arc_core::{
    Clock, DISPLAY_WIDTH_CAP, HistoryRecord, HistoryStatus, OutboxItem, SendOutcomeState,
    SystemClock, encode_hex,
};
use arc_ipc::{JsonRpcId, RPC_INVALID_PARAMS, SendParams, SendResult, SendState};
use arc_proto::{OfferSummary, Ticket, WireMessage};
use arc_safety::sanitize_display;
use arc_transport_iroh::NetworkMode;
use tracing::warn;

use crate::identity::ResolvedTarget;
use crate::rpc::{
    DaemonContext, core_error_response, err_response, ok_response, parse_params,
    validate_mode_flags,
};

pub(in crate::rpc) async fn handle_send(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: SendParams = match parse_params(&id, "send", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };

    if let Some(rate) = parsed.limit_rate_bps {
        ctx.transport.set_upload_limit_bps(rate);
    }

    let resolved_target = match parsed.to.as_deref() {
        Some(raw) => match ctx.identity.resolve_send_target(raw) {
            Ok(target) => Some(target),
            Err(err) => return err_response(Some(id), RPC_INVALID_PARAMS, &err.to_string()),
        },
        None => None,
    };
    let to_id = resolved_target
        .as_ref()
        .and_then(|t| t.endpoints.first().copied());

    if let Err(msg) = validate_mode_flags(
        ctx,
        parsed.lan_only,
        parsed.force_relay,
        parsed.relay_url.as_deref(),
    ) {
        return err_response(Some(id), RPC_INVALID_PARAMS, msg);
    }

    let paths: Vec<PathBuf> = parsed.paths.into_iter().map(PathBuf::from).collect();
    let lan_only = parsed.lan_only.unwrap_or(ctx.mode == NetworkMode::LanOnly);
    let _guard = ctx.enter_transfer();

    match ctx
        .engine
        .send(&paths, to_id, parsed.note.as_deref(), lan_only)
        .await
    {
        Ok(outcome) => {
            let now = SystemClock.now_unix();
            if let Some(peer) = to_id
                && let Some(tel) = ctx.transport.peer_path_telemetry(peer).await
            {
                ctx.engine.events().set_transfer_route(
                    &outcome.transfer_id,
                    Some(tel.route),
                    tel.rtt_ms,
                );
            }

            if parsed.approve == Some(true)
                && let Some(ticket_str) = &outcome.ticket
                && let Ok(decoded) = Ticket::decode(ticket_str, now)
            {
                ctx.transport.require_approval(decoded.root_hash);
            }

            record_send_history(ctx, &outcome, &paths, now).await;

            let state = match outcome.state {
                SendOutcomeState::Queued => SendState::Queued,
            };
            ok_response(
                id,
                SendResult {
                    transfer_id: outcome.transfer_id,
                    ticket: outcome.ticket,
                    state,
                },
            )
        }
        Err(arc_core::CoreError::Undelivered { offer, reason }) => match resolved_target {
            Some(target) => deliver_or_defer(ctx, id, &target, &paths, *offer, reason).await,
            None => core_error_response(id, &arc_core::CoreError::Transport(reason)),
        },
        Err(err) => core_error_response(id, &err),
    }
}

/// Tries a contact's other devices, then saves the offer for retry. A raw endpoint ID has no
/// contact to retry for, so it fails.
async fn deliver_or_defer(
    ctx: &DaemonContext,
    id: JsonRpcId,
    target: &ResolvedTarget,
    paths: &[PathBuf],
    offer: OfferSummary,
    reason: String,
) -> serde_json::Value {
    let offer_id = offer.offer_id;
    let sent = |state| {
        ok_response(
            id.clone(),
            SendResult {
                transfer_id: encode_hex(&offer_id),
                ticket: None,
                state,
            },
        )
    };
    for endpoint in target.endpoints.iter().skip(1) {
        if deliver_offer(ctx, *endpoint, &offer).await {
            return sent(SendState::Queued);
        }
    }
    let Some(to_identity) = target.identity_pub else {
        ctx.engine.abandon_offer(&offer_id, &reason);
        return core_error_response(id, &arc_core::CoreError::Transport(reason));
    };
    let now = SystemClock.now_unix();
    let item = OutboxItem {
        to_identity,
        target_endpoints: target.endpoints.clone(),
        source_paths: paths.to_vec(),
        summary: offer,
        attempts: 1,
        next_retry_unix: now.saturating_add(1),
        created_at_unix: now,
    };
    let identity = ctx.identity.clone();
    let store = std::sync::Arc::clone(&ctx.store);
    match tokio::task::spawn_blocking(move || identity.enqueue_outbox(&store, item)).await {
        Ok(Ok(())) => sent(SendState::Deferred),
        Ok(Err(err)) => {
            ctx.engine.abandon_offer(&offer_id, &err.to_string());
            core_error_response(id, &err)
        }
        Err(join_err) => {
            let msg = format!("enqueue outbox task failed: {join_err}");
            ctx.engine.abandon_offer(&offer_id, &msg);
            err_response(Some(id), arc_ipc::RPC_INTERNAL_ERROR, &msg)
        }
    }
}

/// Sends a queued offer to one endpoint and records the delivery.
pub(crate) async fn deliver_offer(
    ctx: &DaemonContext,
    endpoint: arc_core::EndpointId,
    offer: &OfferSummary,
) -> bool {
    if !ctx.engine.queue_outbound(endpoint, offer) {
        return false;
    }
    let delivered = ctx
        .transport
        .send_wire_direct(endpoint, WireMessage::Offer(offer.clone()))
        .await
        .is_ok();
    if delivered {
        ctx.engine.mark_offer_delivered(&offer.offer_id);
    }
    delivered
}

/// Records ticket shares. Offers to a peer are recorded by the engine once the peer answers.
async fn record_send_history(
    ctx: &DaemonContext,
    outcome: &arc_core::SendOutcome,
    paths: &[PathBuf],
    now_unix: u64,
) {
    let Some(ticket_str) = &outcome.ticket else {
        return;
    };
    let Ok(ticket) = Ticket::decode(ticket_str, now_unix) else {
        return;
    };
    let status = match outcome.state {
        SendOutcomeState::Queued => HistoryStatus::Completed,
    };

    let record = HistoryRecord {
        transfer_id: outcome.transfer_id.clone(),
        peer_id: format!("send:{ticket_str}"),
        file_name: sanitize_display(&ticket.file_name, DISPLAY_WIDTH_CAP),
        dest_path: paths.first().cloned().unwrap_or_default(),
        total_bytes: ticket.total_bytes,
        root_hash: ticket.root_hash,
        status,
        completed_at_unix: now_unix,
        error_reason: None,
        files: Vec::new(),
    };
    let store = std::sync::Arc::clone(&ctx.store);
    let transfer_id = outcome.transfer_id.clone();
    if let Ok(Err(err)) =
        tokio::task::spawn_blocking(move || store.append_history(&record, now_unix)).await
    {
        warn!(error = %err, %transfer_id, "failed to append send history");
    }
}
