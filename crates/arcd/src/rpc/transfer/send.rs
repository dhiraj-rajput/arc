//! `send`, offer delivery and the offline fallback.

use crate::identity::ResolvedTarget;
use crate::rpc::core_error_response;
use crate::rpc::{
    Clock, DISPLAY_WIDTH_CAP, DaemonContext, HistoryRecord, HistoryStatus, JsonRpcId, NetworkMode,
    OfferSummary, OutboxItem, PathBuf, RPC_INVALID_PARAMS, SendOutcomeState, SendParams,
    SendResult, SendState, SystemClock, Ticket, encode_hex, err_response, ok_response,
    sanitize_display, validate_mode_flags, warn,
};
use arc_proto::WireMessage;

pub(in crate::rpc) async fn handle_send(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: SendParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return err_response(
                Some(id),
                RPC_INVALID_PARAMS,
                &format!("invalid send params: {err}"),
            );
        }
    };

    if parsed.approve == Some(true) {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            "--approve is not implemented yet; send without it",
        );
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

            record_send_history(ctx, &outcome, &paths, now);

            let state = match outcome.state {
                SendOutcomeState::Completed => SendState::Completed,
                SendOutcomeState::Queued => SendState::Queued,
                SendOutcomeState::Declined => SendState::Declined,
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
    match ctx.identity.enqueue_outbox(&ctx.store, item) {
        Ok(()) => sent(SendState::Deferred),
        Err(err) => {
            ctx.engine.abandon_offer(&offer_id, &err.to_string());
            core_error_response(id, &err)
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
pub(in crate::rpc) fn record_send_history(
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
        SendOutcomeState::Declined => HistoryStatus::Failed,
        SendOutcomeState::Completed | SendOutcomeState::Queued => HistoryStatus::Completed,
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
    if let Err(err) = ctx.store.append_history(&record, now_unix) {
        warn!(error = %err, transfer_id = %outcome.transfer_id, "failed to append send history");
    }
}
