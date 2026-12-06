//! Follows what peers download from this node, using the `iroh-blobs` provider events.

use std::collections::HashMap;
use std::time::Duration;

use arc_core::{EndpointId, UploadReport};
use iroh_blobs::protocol::GetRequest;
use iroh_blobs::provider::events::{
    ConnectMode, EventMask, EventSender, ProviderMessage, RequestMode, RequestUpdate,
};
use tokio::sync::broadcast;
use tokio::time::MissedTickBehavior;

const PROVIDER_EVENT_CAPACITY: usize = 64;
const REPORT_CHANNEL_CAPACITY: usize = 256;
const REPORT_EVERY: Duration = Duration::from_millis(500);

/// Returns the event sender to give to `BlobsProtocol` and the channel carrying the reports.
pub(crate) fn watch_uploads() -> (EventSender, broadcast::Sender<UploadReport>) {
    let mask = EventMask {
        connected: ConnectMode::Notify,
        get: RequestMode::NotifyLog,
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
                ProviderMessage::GetRequestReceivedNotify(msg) => {
                    let peer = peers.get(&msg.inner.connection_id).copied();
                    let mut request = Request::new(peer, &msg.inner.request);
                    let mut updates = msg.rx;
                    let reports = publisher.clone();
                    tokio::spawn(async move {
                        let mut tick = tokio::time::interval(REPORT_EVERY);
                        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
                        loop {
                            tokio::select! {
                                update = updates.recv() => {
                                    let Ok(Some(update)) = update else { break };
                                    request.apply(&update);
                                    if request.report.finished
                                        || matches!(update, RequestUpdate::Aborted(_))
                                    {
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
    /// Bytes of blobs already finished in this request.
    earlier: u64,
    /// Size of the blob being sent, or zero when it is only metadata.
    current_size: u64,
    current_sent: u64,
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
        }
    }

    fn apply(&mut self, update: &RequestUpdate) {
        match update {
            RequestUpdate::Started(started) => {
                self.earlier = self.earlier.saturating_add(self.current_sent);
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
            RequestUpdate::Aborted(_) => {}
        }
        self.report.bytes = self.earlier.saturating_add(self.current_sent);
    }
}
