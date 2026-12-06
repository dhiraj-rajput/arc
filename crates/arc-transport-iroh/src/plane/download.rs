//! Size-capped blob downloads.
//!
//! The sender declares how large a share is before the receiver agrees to it, so a download
//! that grows past that declaration is aborted. Dropping the future also aborts the download,
//! which is what lets cancel and pause interrupt a transfer.

use std::time::Duration;

use iroh_blobs::HashAndFormat;
use iroh_blobs::api::downloader::{DownloadProgressItem, Downloader, Shuffled};
use n0_future::StreamExt;

use crate::error::TransportError;

/// Longest silence tolerated while connecting or between progress reports.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Protocol overhead tolerated above the declared payload size.
const BASE_SLACK_BYTES: u64 = 1024 * 1024;
/// Additional allowance per file for hash-sequence and file-name metadata.
const PER_FILE_SLACK_BYTES: u64 = 4 * 1024;

/// Largest download tolerated for a share declaring `total_bytes` across `file_count` files.
pub(super) const fn download_cap(total_bytes: u64, file_count: u64) -> u64 {
    total_bytes
        .saturating_add(BASE_SLACK_BYTES)
        .saturating_add(file_count.saturating_mul(PER_FILE_SLACK_BYTES))
}

pub(super) async fn download_capped(
    downloader: &Downloader,
    content: HashAndFormat,
    peer_id: iroh::EndpointId,
    max_bytes: u64,
) -> Result<(), TransportError> {
    let failed = |detail: String| TransportError::Blobs(format!("download failed: {detail}"));
    let stalled = || {
        TransportError::Stream(format!(
            "peer unreachable or stalled for {} seconds",
            IDLE_TIMEOUT.as_secs()
        ))
    };
    let request = downloader.download(content, Shuffled::new(vec![peer_id]));
    let mut progress = tokio::time::timeout(IDLE_TIMEOUT, request.stream())
        .await
        .map_err(|_| stalled())?
        .map_err(|e| failed(e.to_string()))?;

    while let Some(item) = tokio::time::timeout(IDLE_TIMEOUT, progress.next())
        .await
        .map_err(|_| stalled())?
    {
        match item {
            DownloadProgressItem::Progress(received) if received > max_bytes => {
                return Err(failed(format!(
                    "sender is serving more than it declared (limit {max_bytes} bytes)"
                )));
            }
            DownloadProgressItem::Error(err) => return Err(failed(err.to_string())),
            DownloadProgressItem::DownloadError => {
                return Err(failed("peer could not provide the content".to_owned()));
            }
            _ => {}
        }
    }
    Ok(())
}
