//! Offer acceptance, quarantine marking, and completion notification.

use std::path::PathBuf;
use std::sync::Arc;

use arc_core::{OfferId, encode_hex};
use arc_notify::{NotificationAction, NotificationPayload};

use super::receive::apply_quarantine_to_transfer;
use crate::rpc::DaemonContext;

/// Accepts an offer via `ArcEngine`, clears persistent pending entry, applies `C19` quarantine,
/// and broadcasts completion notification (`Phase 4`).
pub async fn accept_offer_and_quarantine(
    ctx: &Arc<DaemonContext>,
    offer_id: OfferId,
    out_dir: PathBuf,
    selection: Option<Vec<usize>>,
    override_fully_trusted: Option<bool>,
) -> anyhow::Result<arc_core::GetOutcome> {
    let transfer_id = encode_hex(&offer_id);
    let record = ctx.engine.get_offer(&offer_id);
    let peer = record.as_ref().map(|r| r.peer);
    if let Some(rec) = &record {
        ctx.engine.events().register_transfer_meta(
            &transfer_id,
            Some(rec.peer),
            None,
            None,
            rec.summary.file_count,
        );
    }
    let outcome = match ctx.engine.accept_offer(offer_id, selection, &out_dir).await {
        Ok(outcome) => outcome,
        Err(err) => {
            ctx.engine.events().clear_transfer(&transfer_id);
            let _ = ctx
                .notifier
                .dispatch(&NotificationPayload::transfer_failed(
                    &transfer_id,
                    &err.to_string(),
                ))
                .await;
            return Err(err.into());
        }
    };
    ctx.record_completed_transfer();

    let (origin_label, default_ft) = match peer {
        Some(ep) => ctx.identity.peer_quarantine_meta(&ep),
        None => ("peer".to_owned(), false),
    };
    let fully_trusted = override_fully_trusted.unwrap_or(default_ft);
    apply_quarantine_to_transfer(ctx, &outcome.transfer_id, &origin_label, fully_trusted).await;
    let _ = ctx
        .notifier
        .resolve_offer_action(NotificationAction::Accept { offer_id })
        .await;
    let _ = ctx
        .notifier
        .dispatch(&NotificationPayload::transfer_complete(
            &outcome.transfer_id,
            &origin_label,
            &outcome.out_dir.to_string_lossy(),
        ))
        .await;
    Ok(outcome)
}
