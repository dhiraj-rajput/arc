//! Size-capped blob downloads with live progress and positive-progress idle deadlines.
//!
//! The sender declares how large a share is before the receiver agrees to it, so a download
//! that grows past that declaration is aborted. Dropping the future also aborts the download,
//! which is what lets cancel and pause interrupt a transfer.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use iroh_blobs::HashAndFormat;
use iroh_blobs::api::downloader::{DownloadProgressItem, Shuffled};
use n0_future::StreamExt;
use tokio::time::{Instant, MissedTickBehavior};

use super::fetch::FetchContext;
use crate::error::TransportError;
use crate::telemetry::{path_telemetry, record_endpoint_telemetry};

/// Longest silence tolerated while connecting or between positive-byte progress reports.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// How often the caller hears how far a download is and which route it uses.
const REPORT_EVERY: Duration = Duration::from_millis(500);

/// Protocol overhead tolerated above the declared payload size.
pub(super) const BASE_SLACK_BYTES: u64 = 1024 * 1024;
/// Additional allowance per file for hash-sequence and file-name metadata.
const PER_FILE_SLACK_BYTES: u64 = 4 * 1024;

/// Largest download tolerated for a share declaring `total_bytes` across `file_count` files.
pub(super) const fn download_cap(total_bytes: u64, file_count: u64) -> u64 {
    total_bytes
        .saturating_add(BASE_SLACK_BYTES)
        .saturating_add(file_count.saturating_mul(PER_FILE_SLACK_BYTES))
}

fn next_idle_deadline() -> Instant {
    Instant::now()
        .checked_add(IDLE_TIMEOUT)
        .unwrap_or_else(Instant::now)
}

/// Records the route currently in use and tells the caller how far the download is.
async fn report(ctx: &FetchContext<'_>, peer_id: iroh::EndpointId, received: u64) {
    if let Some(telemetry) = path_telemetry(ctx.endpoint, peer_id).await {
        record_endpoint_telemetry(ctx.telemetry, *peer_id.as_bytes(), telemetry);
    }
    (ctx.progress)(received);
}

/// Downloads `content` from `peer_id` enforcing `max_bytes`, returning bytes received.
pub(super) async fn download_capped(
    ctx: &FetchContext<'_>,
    content: HashAndFormat,
    peer_id: iroh::EndpointId,
    max_bytes: u64,
) -> Result<u64, TransportError> {
    let budget = AtomicU64::new(0);
    download_capped_shared(ctx, content, peer_id, &budget, max_bytes).await
}

/// Downloads `content` from `peer_id` while enforcing a shared cumulative `total_cap` across
/// concurrent blob downloads via `shared_received`.
pub(super) async fn download_capped_shared(
    ctx: &FetchContext<'_>,
    content: HashAndFormat,
    peer_id: iroh::EndpointId,
    shared_received: &AtomicU64,
    total_cap: u64,
) -> Result<u64, TransportError> {
    let failed = |detail: String| TransportError::Blobs(format!("download failed: {detail}"));
    let stalled = || {
        TransportError::Stream(format!(
            "peer unreachable or stalled for {} seconds",
            IDLE_TIMEOUT.as_secs()
        ))
    };
    let request = ctx
        .downloader
        .download(content, Shuffled::new(vec![peer_id]));
    let mut progress = tokio::time::timeout(IDLE_TIMEOUT, request.stream())
        .await
        .map_err(|_| stalled())?
        .map_err(|e| failed(e.to_string()))?;

    let mut received = 0u64;
    let mut idle_deadline = next_idle_deadline();
    let mut tick = tokio::time::interval(REPORT_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            item = progress.next() => {
                let Some(item) = item else { break };
                match item {
                    DownloadProgressItem::Progress(bytes) if bytes > received => {
                        let delta = bytes.saturating_sub(received);
                        let cumulative = shared_received
                            .fetch_add(delta, Ordering::Relaxed)
                            .saturating_add(delta);
                        if cumulative > total_cap {
                            return Err(failed(format!(
                                "sender is serving more than it declared (limit {total_cap} bytes)"
                            )));
                        }
                        ctx.download_limiter
                            .consume(delta, ctx.download_limit_override_bps)
                            .await;
                        received = bytes;
                        idle_deadline = next_idle_deadline();
                    }
                    DownloadProgressItem::Error(err) => return Err(failed(err.to_string())),
                    DownloadProgressItem::DownloadError => {
                        return Err(failed("peer could not provide the content".to_owned()));
                    }
                    _ => {}
                }
            }
            _ = tick.tick() => {
                report(ctx, peer_id, shared_received.load(Ordering::Relaxed)).await;
            }
            () = tokio::time::sleep_until(idle_deadline) => return Err(stalled()),
        }
    }
    report(ctx, peer_id, shared_received.load(Ordering::Relaxed)).await;
    Ok(received)
}
