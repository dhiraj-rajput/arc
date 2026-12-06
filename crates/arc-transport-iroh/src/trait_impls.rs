//! Transport and `DataPlane` trait implementations for [`IrohTransport`].

use super::{
    BoxFuture, CoreError, DataPlane, EndpointId, FetchContext, FetchResult, IrohTransport,
    NetworkMode, OfferReplyKind, OfferSummary, Ordering, PathBuf, PreparedShare, ProbeCheck,
    ProgressFn, ScannedFile, Ticket, Transport, WireMessage, fetch_by_ticket_blobs,
    fetch_offer_blobs, send_file_blobs, send_wire_over_endpoint,
};

impl Transport for IrohTransport {
    fn endpoint_id(&self) -> EndpointId {
        self.inner.endpoint_id
    }

    fn send_wire(
        &self,
        peer: EndpointId,
        message: WireMessage,
        lan_only: bool,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            if self.inner.shut_down.load(Ordering::SeqCst) {
                return Err(CoreError::Transport("transport is shut down".to_owned()));
            }
            if lan_only && self.inner.mode == NetworkMode::ForceRelay {
                return Err(CoreError::Transport(
                    "cannot satisfy --lan-only while transport is in --force-relay mode".to_owned(),
                ));
            }
            send_wire_over_endpoint(
                &self.inner.endpoint,
                peer,
                message,
                &self.inner.peer_telemetry,
            )
            .await
            .map_err(CoreError::from)
        })
    }

    fn accept_offer(
        &self,
        peer: EndpointId,
        offer_id: arc_core::OfferId,
        selection: Option<Vec<usize>>,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let msg = WireMessage::OfferReply {
                offer_id,
                kind: OfferReplyKind::Accept { selection },
            };
            self.send_wire(peer, msg, self.is_lan_only()).await
        })
    }

    fn doctor_probe(&self) -> BoxFuture<'_, Result<Vec<ProbeCheck>, CoreError>> {
        Box::pin(async move { Ok(self.doctor_probe_with_peer(None).await) })
    }
}

impl DataPlane for IrohTransport {
    fn send_file(
        &self,
        files: Vec<ScannedFile>,
        lan_only: bool,
    ) -> BoxFuture<'_, Result<PreparedShare, CoreError>> {
        Box::pin(async move {
            if self.inner.shut_down.load(Ordering::SeqCst) {
                return Err(CoreError::DataPlane("transport is shut down".to_owned()));
            }
            if lan_only && self.inner.mode == NetworkMode::ForceRelay {
                return Err(CoreError::Transport(
                    "cannot satisfy --lan-only while transport is in --force-relay mode".to_owned(),
                ));
            }
            let store = self.store();
            send_file_blobs(&self.inner.sender_store, store, files)
                .await
                .map_err(CoreError::from)
        })
    }

    fn fetch_by_ticket<'a>(
        &'a self,
        ticket: Ticket,
        out_dir: PathBuf,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<FetchResult, CoreError>> {
        Box::pin(async move {
            if self.inner.shut_down.load(Ordering::SeqCst) {
                return Err(CoreError::DataPlane("transport is shut down".to_owned()));
            }
            let store = self.store();
            let ctx = FetchContext {
                endpoint: &self.inner.endpoint,
                recv_store: &self.inner.recv_store,
                downloader: &self.inner.downloader,
                history_store: store.as_deref(),
                telemetry: &self.inner.peer_telemetry,
                progress,
            };
            fetch_by_ticket_blobs(&ctx, ticket, out_dir)
                .await
                .map_err(CoreError::from)
        })
    }

    fn fetch_offer<'a>(
        &'a self,
        peer: EndpointId,
        summary: OfferSummary,
        selection: Option<Vec<usize>>,
        out_dir: PathBuf,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<FetchResult, CoreError>> {
        Box::pin(async move {
            if self.inner.shut_down.load(Ordering::SeqCst) {
                return Err(CoreError::DataPlane("transport is shut down".to_owned()));
            }
            let store = self.store();
            let ctx = FetchContext {
                endpoint: &self.inner.endpoint,
                recv_store: &self.inner.recv_store,
                downloader: &self.inner.downloader,
                history_store: store.as_deref(),
                telemetry: &self.inner.peer_telemetry,
                progress,
            };
            fetch_offer_blobs(&ctx, peer, summary, selection, out_dir)
                .await
                .map_err(CoreError::from)
        })
    }
}
