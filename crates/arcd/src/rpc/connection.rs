//! Per-connection JSON-RPC framing loop and panic-isolated request execution.

use std::sync::Arc;

use arc_ipc::{
    IncomingFrame, IpcLineReader, JsonRpcErrorResponse, JsonRpcRequest, LocalIpcStream,
    RPC_INTERNAL_ERROR, write_json_line,
};
use tokio::sync::{broadcast, mpsc};
use tracing::{debug, error, warn};

use super::{DaemonContext, dispatch_request};

const REPLY_CHANNEL_CAPACITY: usize = 64;

/// Services a single local IPC connection until EOF, fatal framing error, or write failure.
pub async fn handle_connection(stream: LocalIpcStream, ctx: Arc<DaemonContext>) {
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = IpcLineReader::new(read_half);
    let (reply_tx, mut reply_rx) = mpsc::channel::<serde_json::Value>(REPLY_CHANNEL_CAPACITY);
    let mut event_rx = ctx.engine.events().subscribe();

    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                maybe_reply = reply_rx.recv() => {
                    match maybe_reply {
                        Some(msg) => {
                            if let Err(err) = write_json_line(&mut write_half, &msg).await {
                                debug!(error = %err, "IPC client write error; closing writer");
                                break;
                            }
                        }
                        None => break,
                    }
                }
                event_res = event_rx.recv() => {
                    match event_res {
                        Ok(notif) => {
                            if let Err(err) = write_json_line(&mut write_half, &notif).await {
                                debug!(error = %err, "IPC notification write error; closing writer");
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            debug!(skipped, "slow IPC client lagged on progress notifications");
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });

    let mut pending_workers = Vec::new();

    loop {
        let frame = tokio::select! {
            biased;
            () = ctx.shutdown_requested() => break,
            frame = reader.next_frame() => frame,
        };
        match frame {
            Ok(None) => break,
            Ok(Some(IncomingFrame::MalformedStrike { reply, strikes })) => {
                debug!(strikes, "malformed JSON-RPC strike on IPC connection");
                if let Ok(val) = serde_json::to_value(reply)
                    && reply_tx.send(val).await.is_err()
                {
                    break;
                }
            }
            Ok(Some(IncomingFrame::FatalMalformed { reply, strikes })) => {
                warn!(
                    strikes,
                    "disconnecting IPC client after exceeding malformed JSON strike cap"
                );
                if let Ok(val) = serde_json::to_value(reply) {
                    let _ = reply_tx.send(val).await;
                }
                break;
            }
            Ok(Some(IncomingFrame::Request(req))) => {
                let supervisor = spawn_request(Arc::clone(&ctx), reply_tx.clone(), req);
                pending_workers.retain(|h: &tokio::task::JoinHandle<()>| !h.is_finished());
                pending_workers.push(supervisor);
            }
            Err(err) => {
                debug!(error = %err, "IPC reader terminated");
                break;
            }
        }
    }

    for handle in pending_workers {
        let _ = handle.await;
    }
    drop(reply_tx);
    let _ = writer_task.await;
}

/// Runs one request on its own task so a panic is contained without killing `arcd` (§3.8).
fn spawn_request(
    ctx: Arc<DaemonContext>,
    reply: mpsc::Sender<serde_json::Value>,
    req: JsonRpcRequest<serde_json::Value>,
) -> tokio::task::JoinHandle<()> {
    let req_id = req.id.clone();
    tokio::spawn(async move {
        let inner = tokio::spawn(async move { dispatch_request(&ctx, req).await });
        let response = match inner.await {
            Ok(val) => val,
            Err(join_err) => {
                error!(error = %join_err, "isolated RPC request task panicked or failed");
                serde_json::to_value(JsonRpcErrorResponse::new(
                    Some(req_id),
                    RPC_INTERNAL_ERROR,
                    "internal daemon error",
                    None,
                ))
                .unwrap_or(serde_json::Value::Null)
            }
        };
        if !response.is_null() {
            let _ = reply.send(response).await;
        }
    })
}
