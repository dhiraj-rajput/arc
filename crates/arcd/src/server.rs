//! The IPC accept loop, graceful task draining, and process termination signals.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use arc_ipc::{InstanceLock, LocalIpcListener};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

use super::{
    BackgroundPumps, DaemonConfig, PUMP_DRAIN_TIMEOUT, SHUTDOWN_DRAIN_TIMEOUT, start_daemon,
};
use crate::rpc::{DaemonContext, handle_connection};

/// Waits up to `timeout` for every handle in `handles` to finish, then aborts and awaits any
/// remaining tasks so no orphaned futures outlive shutdown.
async fn drain_or_abort(handles: Vec<JoinHandle<()>>, timeout: Duration) {
    let deadline = tokio::time::Instant::now().checked_add(timeout);
    let mut iter = handles.into_iter();
    let mut to_abort = Vec::new();

    for mut handle in &mut iter {
        let remaining = deadline.map_or(timeout, |d| {
            d.saturating_duration_since(tokio::time::Instant::now())
        });
        if remaining.is_zero() || tokio::time::timeout(remaining, &mut handle).await.is_err() {
            handle.abort();
            to_abort.push(handle);
            break;
        }
    }
    for handle in iter {
        handle.abort();
        to_abort.push(handle);
    }
    for handle in to_abort {
        let _ = handle.await;
    }
}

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
        notified.as_mut().enable();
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

    // Drain in-flight IPC connection handlers, aborting any that exceed the drain timeout.
    drain_or_abort(conn_tasks, SHUTDOWN_DRAIN_TIMEOUT).await;

    // Ensure shutdown flag is raised and wake all pumps and background transfer tasks.
    loop_ctx.request_shutdown();

    let bg_tasks = loop_ctx.take_background_tasks();
    drain_or_abort(bg_tasks, PUMP_DRAIN_TIMEOUT).await;

    let pump_handles = vec![pumps.wire, pumps.route, pumps.outbox, pumps.upload];
    drain_or_abort(pump_handles, PUMP_DRAIN_TIMEOUT).await;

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

/// Runs `arcd` until `SIGINT`, `SIGTERM`, Windows console close/shutdown, or an IPC `shutdown`
/// request triggers graceful teardown.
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
        match signal(SignalKind::terminate()) {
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
    #[cfg(windows)]
    {
        wait_for_windows_signal().await;
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(windows)]
async fn wait_for_windows_signal() {
    use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_shutdown};

    let mut sig_c = ctrl_c().ok();
    let mut sig_break = ctrl_break().ok();
    let mut sig_close = ctrl_close().ok();
    let mut sig_shutdown = ctrl_shutdown().ok();

    if sig_c.is_none() && sig_break.is_none() && sig_close.is_none() && sig_shutdown.is_none() {
        let _ = tokio::signal::ctrl_c().await;
        return;
    }

    tokio::select! {
        () = async {
            match sig_c.as_mut() {
                Some(s) => { let _ = s.recv().await; }
                None => std::future::pending().await,
            }
        } => {}
        () = async {
            match sig_break.as_mut() {
                Some(s) => { let _ = s.recv().await; }
                None => std::future::pending().await,
            }
        } => {}
        () = async {
            match sig_close.as_mut() {
                Some(s) => { let _ = s.recv().await; }
                None => std::future::pending().await,
            }
        } => {}
        () = async {
            match sig_shutdown.as_mut() {
                Some(s) => { let _ = s.recv().await; }
                None => std::future::pending().await,
            }
        } => {}
    }
}
