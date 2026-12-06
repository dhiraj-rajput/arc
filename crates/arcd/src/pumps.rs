//! Background tasks: inbound messages, route changes and outbox retries.

use super::handle_incoming_wire_message;
use crate::rpc::{DaemonContext, DaemonEngine, deliver_offer};
use arc_core::{Clock, OutboxItem, SystemClock};
use arc_transport_iroh::IrohTransport;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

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

pub(super) struct BackgroundPumps {
    pub(super) wire: JoinHandle<()>,
    pub(super) route: JoinHandle<()>,
    pub(super) outbox: JoinHandle<()>,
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
        if deliver_offer(ctx, *endpoint, &item.summary).await {
            ctx.identity.mark_outbox_delivered(&ctx.store, &offer_id);
            return;
        }
    }
    ctx.identity
        .mark_outbox_retry_failed(&ctx.store, &offer_id, now_unix);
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
            if outbox_ctx.is_shutting_down() {
                break;
            }
            tokio::select! {
                _ = interval.tick() => {
                    outbox_ctx.engine.sweep_expired();
                    let now_unix = SystemClock.now_unix();
                    let due = outbox_ctx.identity.due_outbox_items(now_unix);
                    for item in due {
                        retry_outbox_item(&outbox_ctx, &item, now_unix).await;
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
            if route_ctx.is_shutting_down() {
                break;
            }
            tokio::select! {
                res = rx.recv() => {
                    match res {
                        Ok(transition) => {
                            route_engine.events().emit_route_changed(&transition);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                () = &mut notified => break,
            }
        }
    })
}
