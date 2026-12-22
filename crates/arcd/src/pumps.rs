//! Background tasks: inbound messages, route changes, upload telemetry, and outbox retries.

use std::sync::Arc;
use std::time::Duration;

use arc_core::{Clock, OutboxItem, SystemClock, UploadReport};
use arc_transport_iroh::IrohTransport;
use tokio::sync::Notify;
use tokio::task::{JoinHandle, JoinSet};
use tracing::warn;

use super::handle_incoming_wire_message;
use crate::rpc::{DaemonContext, DaemonEngine, deliver_offer};

const MAX_CONCURRENT_OUTBOX_RETRIES: usize = 4;

pub(super) struct BackgroundPumps {
    pub(super) wire: JoinHandle<()>,
    pub(super) route: JoinHandle<()>,
    pub(super) outbox: JoinHandle<()>,
    pub(super) upload: JoinHandle<()>,
}

pub(super) fn spawn_wire_pump(
    ctx: &Arc<DaemonContext>,
    shutdown_notify: &Arc<Notify>,
) -> JoinHandle<()> {
    let wire_rx = ctx.transport.take_wire_receiver();
    let wire_ctx = Arc::clone(ctx);
    let wire_shutdown = Arc::clone(shutdown_notify);
    tokio::spawn(async move {
        if let Some(mut rx) = wire_rx {
            loop {
                let notified = wire_shutdown.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if wire_ctx.is_shutting_down() {
                    break;
                }
                tokio::select! {
                    maybe_msg = rx.recv() => {
                        match maybe_msg {
                            Some((from, msg)) => {
                                handle_incoming_wire_message(&wire_ctx, from, msg).await;
                            }
                            None => break,
                        }
                    }
                    () = &mut notified => break,
                }
            }
        }
    })
}

/// Delivers one saved offer, or schedules its next attempt.
async fn retry_outbox_item(ctx: &Arc<DaemonContext>, item: &OutboxItem, now_unix: u64) {
    let offer_id = item.summary.offer_id;
    if ctx
        .engine
        .offer_state(&offer_id)
        .is_some_and(|state| state.is_terminal())
    {
        ctx.identity.mark_outbox_delivered(&ctx.store, &offer_id);
        return;
    }
    for endpoint in &item.target_endpoints {
        if ctx.is_shutting_down() {
            return;
        }
        if deliver_offer(ctx, *endpoint, &item.summary).await {
            ctx.identity.mark_outbox_delivered(&ctx.store, &offer_id);
            return;
        }
    }
    ctx.identity
        .mark_outbox_retry_failed(&ctx.store, &offer_id, now_unix);
}

/// Runs due outbox retries concurrently with a bounded concurrency limit so one offline peer
/// cannot stall deliveries to other contacts.
async fn run_due_outbox_retries(ctx: &Arc<DaemonContext>, due: Vec<OutboxItem>, now_unix: u64) {
    let mut tasks = JoinSet::new();
    for item in due {
        while tasks.len() >= MAX_CONCURRENT_OUTBOX_RETRIES {
            let _ = tasks.join_next().await;
        }
        let task_ctx = Arc::clone(ctx);
        tasks.spawn(async move {
            retry_outbox_item(&task_ctx, &item, now_unix).await;
        });
    }
    while tasks.join_next().await.is_some() {}
}

/// Tells clients, and the desktop, when a pairing this daemon hosts reaches a new stage.
pub(super) async fn announce_hosted_pairing(ctx: &Arc<DaemonContext>) {
    let now_unix = SystemClock.now_unix();
    let status = ctx.identity.pairing_status(now_unix);
    let stage = format!(
        "{}:{}",
        status.status,
        status.session_id.as_deref().unwrap_or("")
    );
    if !ctx.note_pair_stage(&stage) {
        return;
    }
    let peer = status.peer_handle.clone();
    let awaiting_sas = status.status == "awaiting_sas";
    ctx.engine
        .events()
        .emit_pair_changed(arc_ipc::PairChangedEvent {
            role: "host".to_owned(),
            status: status.status,
            session_id: status.session_id,
            peer_handle: status.peer_handle,
            peer_fingerprint: status.peer_fingerprint,
            sas_words: status.sas_words,
        });
    if awaiting_sas {
        let who = peer.as_deref().unwrap_or("a device");
        let summary = format!("{who} wants to pair. Run `arc pair` and check the security words.");
        let _ = ctx
            .notifier
            .dispatch(&arc_notify::NotificationPayload::security_alert(&summary))
            .await;
    }
}

pub(super) fn spawn_outbox_pump(
    ctx: &Arc<DaemonContext>,
    shutdown_notify: &Arc<Notify>,
) -> JoinHandle<()> {
    let outbox_ctx = Arc::clone(ctx);
    let outbox_shutdown = Arc::clone(shutdown_notify);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            let notified = outbox_shutdown.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if outbox_ctx.is_shutting_down() {
                break;
            }
            tokio::select! {
                _ = interval.tick() => {
                    outbox_ctx.engine.sweep_expired();
                    let now_unix = SystemClock.now_unix();
                    let _ = outbox_ctx.identity.sweep_expired_outbox(&outbox_ctx.store, now_unix);
                    let _ = outbox_ctx.identity.sweep_expired_pairings(now_unix);
                    announce_hosted_pairing(&outbox_ctx).await;
                    let due = outbox_ctx.identity.due_outbox_items(now_unix);
                    if !due.is_empty() {
                        tokio::select! {
                            () = run_due_outbox_retries(&outbox_ctx, due, now_unix) => {}
                            () = outbox_ctx.shutdown_requested() => break,
                        }
                    }
                }
                () = &mut notified => break,
            }
        }
    })
}

pub(super) fn spawn_route_pump(
    ctx: &Arc<DaemonContext>,
    transport: &IrohTransport,
    engine: &Arc<DaemonEngine>,
    shutdown_notify: &Arc<Notify>,
) -> JoinHandle<()> {
    let mut rx = transport.subscribe_route_changes();
    let route_ctx = Arc::clone(ctx);
    let route_engine = Arc::clone(engine);
    let route_shutdown = Arc::clone(shutdown_notify);
    tokio::spawn(async move {
        loop {
            let notified = route_shutdown.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if route_ctx.is_shutting_down() {
                break;
            }
            tokio::select! {
                res = rx.recv() => {
                    match res {
                        Ok(transition) => {
                            route_engine.events().emit_route_changed(&transition);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(skipped, "route pump lagged behind broadcast channel");
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                () = &mut notified => break,
            }
        }
    })
}

/// Turns what peers download from this node into progress events for the sender.
pub(super) fn spawn_upload_pump(
    ctx: &Arc<DaemonContext>,
    shutdown_notify: &Arc<Notify>,
) -> JoinHandle<()> {
    let mut rx = ctx.transport.subscribe_uploads();
    let upload_ctx = Arc::clone(ctx);
    let upload_shutdown = Arc::clone(shutdown_notify);
    tokio::spawn(async move {
        loop {
            let notified = upload_shutdown.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if upload_ctx.is_shutting_down() {
                break;
            }
            tokio::select! {
                res = rx.recv() => {
                    match res {
                        Ok(report) => forward_upload(&upload_ctx, &report).await,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(skipped, "upload pump lagged behind broadcast channel");
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                () = &mut notified => break,
            }
        }
    })
}

async fn forward_upload(ctx: &Arc<DaemonContext>, report: &UploadReport) {
    // Records the route in use, which the progress event then names.
    if let Some(peer) = report.peer {
        let _ = ctx.transport.peer_path_telemetry(peer).await;
    }
    let events = ctx.engine.events();
    if let Some(transfer_id) = ctx.engine.report_upload(report)
        && let Some(peer) = report.peer
        && !report.finished
    {
        events.set_transfer_peer(&transfer_id, peer);
    }
}
