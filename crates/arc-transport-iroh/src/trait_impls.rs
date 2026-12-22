//! `Transport` and `DataPlane` trait implementations for [`IrohTransport`].

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use arc_core::{
    BoxFuture, CoreError, DataPlane, EndpointId, FetchResult, OfferId, PreparedShare, ProbeCheck,
    ProgressFn, Transport,
};
use arc_proto::{OfferReplyKind, OfferSummary, Ticket, WireMessage};
use arc_safety::ScannedFile;
use iroh::TransportAddr;

use crate::config::NetworkMode;
use crate::control::send_wire_over_endpoint;
use crate::error::TransportError;
use crate::plane::{
    FetchContext, delete_tags_for_hash, fetch_by_ticket_blobs, fetch_offer_blobs, send_file_blobs,
};
use crate::telemetry::is_lan_ip;
use crate::transport::IrohTransport;

impl Transport for IrohTransport {
    fn endpoint_id(&self) -> EndpointId {
        self.inner.endpoint_id
    }

    fn is_lan_only(&self) -> bool {
        self.inner.mode == NetworkMode::LanOnly
    }

    fn send_wire(
        &self,
        peer: EndpointId,
        message: WireMessage,
        lan_only: bool,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            if self.inner.shut_down.load(Ordering::SeqCst) {
                return Err(CoreError::from(TransportError::Shutdown));
            }
            if lan_only && self.inner.mode == NetworkMode::ForceRelay {
                return Err(CoreError::Transport(
                    "cannot satisfy --lan-only while transport is in --force-relay mode".to_owned(),
                ));
            }
            // In Hybrid mode, reject upfront if the peer already has known addresses and none are LAN.
            if lan_only
                && self.inner.mode == NetworkMode::Hybrid
                && let Ok(peer_id) = iroh::EndpointId::from_bytes(&peer)
                && let Some(info) = self.inner.endpoint.remote_info(peer_id).await
            {
                let mut saw_any = false;
                let mut saw_lan = false;
                for addr_info in info.addrs() {
                    saw_any = true;
                    if let TransportAddr::Ip(sock) = addr_info.addr()
                        && is_lan_ip(sock.ip())
                    {
                        saw_lan = true;
                        break;
                    }
                }
                if saw_any && !saw_lan {
                    return Err(CoreError::Transport(
                        "cannot satisfy --lan-only: peer has no direct LAN address".to_owned(),
                    ));
                }
            }
            if !lan_only {
                self.hint_configured_relays_for_peer(peer);
            }
            send_wire_over_endpoint(
                &self.inner.endpoint,
                peer,
                message,
                &self.inner.peer_telemetry,
                self.inner.connect_timeout,
                lan_only || self.is_lan_only(),
            )
            .await
            .map_err(CoreError::from)
        })
    }

    fn accept_offer(
        &self,
        peer: EndpointId,
        offer_id: OfferId,
        selection: Option<Vec<usize>>,
    ) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            let wire_selection = match selection {
                Some(indices) => Some(
                    indices
                        .into_iter()
                        .map(|idx| {
                            u32::try_from(idx).map_err(|_| {
                                CoreError::Transport(format!(
                                    "selection index {idx} exceeds u32::MAX"
                                ))
                            })
                        })
                        .collect::<Result<Vec<u32>, CoreError>>()?,
                ),
                None => None,
            };
            let msg = WireMessage::OfferReply {
                offer_id,
                kind: OfferReplyKind::Accept {
                    selection: wire_selection,
                },
            };
            self.send_wire(peer, msg, self.is_lan_only()).await
        })
    }

    fn doctor_probe(&self) -> BoxFuture<'_, Result<Vec<ProbeCheck>, CoreError>> {
        Box::pin(async move { Ok(self.doctor_probe(None, true).await) })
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
                return Err(CoreError::from(TransportError::Shutdown));
            }
            if lan_only && self.inner.mode == NetworkMode::ForceRelay {
                return Err(CoreError::Transport(
                    "cannot satisfy --lan-only while transport is in --force-relay mode".to_owned(),
                ));
            }
            let store = self.store();
            let share = send_file_blobs(&self.inner.sender_store, store, files)
                .await
                .map_err(CoreError::from)?;
            self.inner
                .revoked_hashes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&share.root_hash);
            Ok(share)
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
                return Err(CoreError::from(TransportError::Shutdown));
            }
            self.hint_configured_relays_for_peer(ticket.endpoint_id);
            let store = self.store();
            let ctx = FetchContext {
                endpoint: &self.inner.endpoint,
                recv_store: &self.inner.recv_store,
                downloader: &self.inner.downloader,
                history_store: store.as_deref(),
                telemetry: &self.inner.peer_telemetry,
                download_limiter: &self.inner.download_limiter,
                download_limit_override_bps: None,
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
                return Err(CoreError::from(TransportError::Shutdown));
            }
            self.hint_configured_relays_for_peer(peer);
            let store = self.store();
            let ctx = FetchContext {
                endpoint: &self.inner.endpoint,
                recv_store: &self.inner.recv_store,
                downloader: &self.inner.downloader,
                history_store: store.as_deref(),
                telemetry: &self.inner.peer_telemetry,
                download_limiter: &self.inner.download_limiter,
                download_limit_override_bps: None,
                progress,
            };
            fetch_offer_blobs(&ctx, peer, summary, selection, out_dir)
                .await
                .map_err(CoreError::from)
        })
    }

    fn revoke_share(&self, root_hash: [u8; 32]) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async move {
            if self.inner.shut_down.load(Ordering::SeqCst) {
                return Err(CoreError::from(TransportError::Shutdown));
            }
            self.inner
                .revoked_hashes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(root_hash);
            self.inner.approvals.clear(&root_hash);
            delete_tags_for_hash(&self.inner.sender_store, root_hash)
                .await
                .map_err(CoreError::from)
        })
    }
}
