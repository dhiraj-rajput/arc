//! Messages arriving from peers.

use crate::env::resolve_default_downloads_dir;
use crate::rpc::{DaemonContext, accept_offer_and_quarantine};
use arc_core::{Clock, Fs, OfferAction, PolicyDecision, RealFs, SystemClock, encode_hex};
use arc_notify::NotificationPayload;
use arc_proto::{OfferReplyKind, WireMessage};
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{debug, warn};

pub(super) async fn handle_incoming_wire_message(
    ctx: &Arc<DaemonContext>,
    from: arc_core::EndpointId,
    msg: WireMessage,
) {
    let now_unix = SystemClock.now_unix();
    if ctx
        .identity
        .handle_pairing_wire(&ctx.transport, &ctx.store, from, &msg, now_unix)
        .await
    {
        return;
    }

    if let WireMessage::Offer(ref summary) = msg {
        handle_inbound_offer(ctx, from, summary, now_unix).await;
        return;
    }

    if let Err(err) = ctx.engine.handle_wire_message(from, msg) {
        warn!(error = %err, "rejected incoming control-plane wire message");
    }
}

async fn send_offer_decline(
    ctx: &Arc<DaemonContext>,
    from: arc_core::EndpointId,
    offer_id: [u8; 16],
    reason: String,
) {
    let reply = WireMessage::OfferReply {
        offer_id,
        kind: OfferReplyKind::Decline { reason },
    };
    let _ = ctx.transport.send_wire_direct(from, reply).await;
}

/// Queues the offer in the engine. A repeat of another pending or recently declined offer is
/// declined so its sender is not left waiting; a redelivery of the same offer is ignored.
async fn accept_engine_offer(
    ctx: &Arc<DaemonContext>,
    from: arc_core::EndpointId,
    summary: &arc_proto::OfferSummary,
) -> bool {
    match ctx.engine.receive_offer(from, summary.clone()) {
        Ok(OfferAction::Pending(_)) => true,
        Ok(OfferAction::IgnoredDuplicate) => {
            if ctx.engine.get_offer(&summary.offer_id).is_none() {
                let reason = "the same content is already pending or was recently declined";
                send_offer_decline(ctx, from, summary.offer_id, reason.to_owned()).await;
            }
            false
        }
        Err(err) => {
            warn!(error = %err, "rejected inbound offer");
            false
        }
    }
}

async fn handle_inbound_offer(
    ctx: &Arc<DaemonContext>,
    from: arc_core::EndpointId,
    summary: &arc_proto::OfferSummary,
    now_unix: u64,
) {
    let dl_dir = resolve_default_downloads_dir(&ctx.data_dir);
    let available = RealFs.available_space(&dl_dir).unwrap_or(u64::MAX);
    let pending = ctx.engine.pending_offers();
    let pending_from_peer = pending.iter().filter(|r| r.peer == from).count();
    let (decision, sender_label, _fully_trusted) = ctx.identity.evaluate_inbound_offer(
        from,
        summary,
        pending.len(),
        pending_from_peer,
        available,
        now_unix,
    );

    match decision {
        PolicyDecision::DropSilent => {
            debug!(peer = %encode_hex(&from[..8]), "dropped offer from blocked/revoked peer");
        }
        PolicyDecision::RejectRateLimited => {
            send_offer_decline(
                ctx,
                from,
                summary.offer_id,
                "rate limit exceeded".to_owned(),
            )
            .await;
        }
        PolicyDecision::RejectOverCap { reason } => {
            send_offer_decline(ctx, from, summary.offer_id, reason).await;
        }
        PolicyDecision::AutoAcceptInsufficientSpace {
            required,
            available: avail,
        } => {
            let msg =
                format!("insufficient disk space for auto-accept: need {required}, have {avail}");
            let payload =
                NotificationPayload::transfer_failed(&encode_hex(&summary.offer_id), &msg);
            let _ = ctx.notifier.dispatch(&payload).await;
            send_offer_decline(ctx, from, summary.offer_id, msg).await;
        }
        PolicyDecision::AutoAccept {
            dest_dir,
            fully_trusted: auto_ft,
        } => {
            if !accept_engine_offer(ctx, from, summary).await {
                return;
            }
            let out = dest_dir.map_or(dl_dir, PathBuf::from);
            let offer_id = summary.offer_id;
            let auto_ctx = Arc::clone(ctx);
            tokio::spawn(async move {
                if let Err(err) =
                    accept_offer_and_quarantine(&auto_ctx, offer_id, out, None, Some(auto_ft)).await
                {
                    warn!(error = %err, "auto-accept offer download failed");
                }
            });
        }
        PolicyDecision::QueueSilent => {
            accept_engine_offer(ctx, from, summary).await;
        }
        PolicyDecision::PendingNotify => {
            if !accept_engine_offer(ctx, from, summary).await {
                return;
            }
            if let Some(rec) = ctx.engine.get_offer(&summary.offer_id) {
                ctx.engine
                    .events()
                    .emit_offer_received(ctx.identity.format_offer_item(&rec));
            }
            let payload = NotificationPayload::incoming_offer(
                summary.offer_id,
                &sender_label,
                summary.file_count,
                summary.total_bytes,
                &summary.top_names,
                summary.note.as_deref(),
            );
            let _ = ctx.notifier.dispatch(&payload).await;
        }
    }
}
