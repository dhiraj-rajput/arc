//! The IPC accept loop and process lifetime.

use super::{BackgroundPumps, DaemonConfig, SHUTDOWN_DRAIN_TIMEOUT, start_daemon};
use crate::rpc::{DaemonContext, handle_connection};
use anyhow::Context;
use arc_ipc::{InstanceLock, LocalIpcListener};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

pub(super) async fn run_accept_loop(
    instance_lock: InstanceLock,
    mut listener: LocalIpcListener,
    loop_ctx: Arc<DaemonContext>,
    loop_shutdown: Arc<Notify>,
    pumps: BackgroundPumps,
    loop_ipc_path: PathBuf,
) -> anyhow::Result<()> {
    let _lock = instance_lock;
    let mut conn_tasks: Vec<JoinHandle<()>> = Vec::new();

    loop {
        let notified = loop_shutdown.notified();
        tokio::pin!(notified);
        if loop_ctx.is_shutting_down() {
            break;
        }
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok(stream) => {
                        let conn_ctx = Arc::clone(&loop_ctx);
                        let handle = tokio::spawn(async move {
                            handle_connection(stream, conn_ctx).await;
                        });
                        conn_tasks.retain(|h| !h.is_finished());
                        conn_tasks.push(handle);
                    }
                    Err(err) => {
                        error!(error = %err, "IPC accept error");
                    }
                }
            }
            () = &mut notified => {
                debug!("daemon loop received shutdown signal");
                break;
            }
        }
    }

    // Wait briefly for in-flight IPC connection handlers to finish writing final replies.
    let _ = tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
        for handle in conn_tasks {
            let _ = handle.await;
        }
    })
    .await;

    loop_shutdown.notify_waiters();
    pumps.wire.abort();
    pumps.route.abort();
    pumps.outbox.abort();
    pumps.upload.abort();
    let _ = pumps.wire.await;
    let _ = pumps.route.await;
    let _ = pumps.outbox.await;
    let _ = pumps.upload.await;

    if let Err(err) = loop_ctx.transport.shutdown().await {
        warn!(error = %err, "IrohTransport shutdown error");
    }

    #[cfg(unix)]
    {
        if let Err(err) = std::fs::remove_file(&loop_ipc_path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            debug!(error = %err, path = %loop_ipc_path.display(), "failed removing IPC socket on exit");
        }
    }
    #[cfg(not(unix))]
    {
        let _ = &loop_ipc_path;
    }

    Ok(())
}

/// Runs `arcd` until `SIGINT`, `SIGTERM`, or an IPC `shutdown` request triggers graceful teardown.
pub async fn run_daemon(config: DaemonConfig) -> anyhow::Result<()> {
    let started = start_daemon(config).await?;
    let sig_notify = Arc::clone(&started.shutdown_notify);
    let sig_ctx = Arc::clone(&started.ctx);

    let signal_task = tokio::spawn(async move {
        wait_for_termination_signal().await;
        info!("termination signal received; shutting down arcd gracefully");
        sig_ctx.request_shutdown();
        sig_notify.notify_waiters();
    });

    let res = started.task.await.context("daemon main task failed")?;
    signal_task.abort();
    res
}

async fn wait_for_termination_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let sigterm = signal(SignalKind::terminate());
        match sigterm {
            Ok(mut term_stream) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term_stream.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
