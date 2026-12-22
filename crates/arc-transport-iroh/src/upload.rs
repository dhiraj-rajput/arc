//! Follows what peers download from this node, using the `iroh-blobs` provider events,
//! and enforces immediate rejection of cancelled/revoked share hashes.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use arc_core::{EndpointId, UploadReport};
use iroh_blobs::protocol::GetRequest;
use iroh_blobs::provider::events::{
    AbortReason, ConnectMode, EventMask, EventSender, ProviderMessage, RequestMode, RequestUpdate,
};
use tokio::sync::broadcast;
use tokio::time::MissedTickBehavior;

use crate::approval::ApprovalRegistry;
use crate::throttle::BandwidthLimiter;

const PROVIDER_EVENT_CAPACITY: usize = 64;
const REPORT_CHANNEL_CAPACITY: usize = 256;
const REPORT_EVERY: Duration = Duration::from_millis(500);

fn is_revoked(revoked_hashes: &Mutex<HashSet<[u8; 32]>>, hash: &[u8; 32]) -> bool {
    revoked_hashes
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains(hash)
}

/// Returns the event sender to give to `BlobsProtocol` and the channel carrying the reports.
#[allow(clippy::too_many_lines)]
pub(crate) fn watch_uploads(
    revoked_hashes: Arc<Mutex<HashSet<[u8; 32]>>>,
    approvals: Arc<ApprovalRegistry>,
    upload_limiter: Arc<BandwidthLimiter>,
) -> (EventSender, broadcast::Sender<UploadReport>) {
    let mask = EventMask {
        connected: ConnectMode::Notify,
        get: RequestMode::InterceptLog,
        get_many: RequestMode::InterceptLog,
        ..EventMask::DEFAULT
    };
    let (events, mut messages) = EventSender::channel(PROVIDER_EVENT_CAPACITY, mask);
    let (reports, _) = broadcast::channel(REPORT_CHANNEL_CAPACITY);
    let publisher = reports.clone();
    tokio::spawn(async move {
        let mut peers: HashMap<u64, EndpointId> = HashMap::new();
        while let Some(message) = messages.recv().await {
            match message {
                ProviderMessage::ClientConnectedNotify(msg) => {
                    if let Some(id) = msg.inner.endpoint_id {
                        peers.insert(msg.inner.connection_id, *id.as_bytes());
                    }
                }
                ProviderMessage::ConnectionClosed(msg) => {
                    peers.remove(&msg.inner.connection_id);
                }
                ProviderMessage::GetRequestReceived(msg) => {
                    let hash_bytes = *msg.inner.request.hash.as_bytes();
                    if is_revoked(&revoked_hashes, &hash_bytes) {
                        let _ = msg.tx.send(Err(AbortReason::Permission)).await;
                        continue;
                    }
                    let peer = peers.get(&msg.inner.connection_id).copied();
                    let approvals_clone = Arc::clone(&approvals);
                    let limiter = Arc::clone(&upload_limiter);
                    let reports = publisher.clone();
                    tokio::spawn(async move {
                        if !approvals_clone.authorize(&hash_bytes, peer).await {
                            let _ = msg.tx.send(Err(AbortReason::Permission)).await;
                            return;
                        }
                        let _ = msg.tx.send(Ok(())).await;
                        let mut request = Request::new(peer, &msg.inner.request);
                        let mut updates = msg.rx;
                        let mut last_reported_bytes = 0u64;
                        let mut tick = tokio::time::interval(REPORT_EVERY);
                        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
                        loop {
                            tokio::select! {
                                update = updates.recv() => {
                                    let Ok(Some(update)) = update else { break };
                                    request.apply(&update);
                                    if request.report.bytes > last_reported_bytes {
                                        let delta = request.report.bytes.saturating_sub(last_reported_bytes);
                                        last_reported_bytes = request.report.bytes;
                                        limiter.consume(delta, None).await;
                                    }
                                    if request.report.finished || request.aborted {
                                        break;
                                    }
                                }
                                _ = tick.tick() => {
                                    let _ = reports.send(request.report);
                                }
                            }
                        }
                        let _ = reports.send(request.report);
                    });
                }
                ProviderMessage::GetManyRequestReceived(msg) => {
                    let blocked = {
                        let guard = revoked_hashes
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        msg.inner
                            .request
                            .hashes
                            .iter()
                            .any(|h| guard.contains(h.as_bytes()))
                    };
                    if blocked {
                        let _ = msg.tx.send(Err(AbortReason::Permission)).await;
                        continue;
                    }
                    let peer = peers.get(&msg.inner.connection_id).copied();
                    let hashes: Vec<[u8; 32]> = msg
                        .inner
                        .request
                        .hashes
                        .iter()
                        .map(|h| *h.as_bytes())
                        .collect();
                    let approvals_clone = Arc::clone(&approvals);
                    tokio::spawn(async move {
                        for h in &hashes {
                            if !approvals_clone.authorize(h, peer).await {
                                let _ = msg.tx.send(Err(AbortReason::Permission)).await;
                                return;
                            }
                        }
                        let _ = msg.tx.send(Ok(())).await;
                    });
                }
                _ => {}
            }
        }
    });
    (events, reports)
}

/// Running byte count of one get request.
#[derive(Debug)]
struct Request {
    report: UploadReport,
    /// Bytes of payload blobs already completed in this request.
    earlier: u64,
    /// Size of the blob being sent, or zero when it is only metadata.
    current_size: u64,
    current_sent: u64,
    aborted: bool,
}

impl Request {
    fn new(peer: Option<EndpointId>, request: &GetRequest) -> Self {
        Self {
            report: UploadReport {
                peer,
                root_hash: *request.hash.as_bytes(),
                bytes: 0,
                finished: false,
                root_only: request.ranges.is_blob(),
            },
            earlier: 0,
            current_size: 0,
            current_sent: 0,
            aborted: false,
        }
    }

    fn apply(&mut self, update: &RequestUpdate) {
        match update {
            RequestUpdate::Started(started) => {
                // Starting the next blob means the prior blob finished streaming completely;
                // accumulate its full `current_size` rather than the possibly-stale `current_sent`.
                self.earlier = self.earlier.saturating_add(self.current_size);
                // In a request for a whole collection the first two blobs are the hash list
                // and the file names, which are not part of the payload.
                let payload = self.report.root_only || started.index >= 2;
                self.current_size = if payload { started.size } else { 0 };
                self.current_sent = 0;
            }
            RequestUpdate::Progress(progress) => {
                self.current_sent = progress.end_offset.min(self.current_size);
            }
            RequestUpdate::Completed(_) => {
                self.current_sent = self.current_size;
                self.report.finished = true;
            }
            RequestUpdate::Aborted(_) => {
                self.aborted = true;
                self.report.finished = false;
            }
        }
        self.report.bytes = self.earlier.saturating_add(self.current_sent);
    }
}
