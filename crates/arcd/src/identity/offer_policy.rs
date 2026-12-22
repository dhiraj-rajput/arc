//! How an inbound offer is judged and described.

use std::path::PathBuf;

use super::DaemonIdentityManager;
use arc_core::{
    AutoAcceptRule, EndpointId, PeerTrustSnapshot, PolicyDecision, PolicyEvalInput, encode_hex,
    evaluate_offer_policy,
};
use arc_identity::TrustMode;
use arc_ipc::OfferItem;
use arc_proto::OfferSummary;

impl DaemonIdentityManager {
    /// Evaluates inbound offer policy for `(peer, summary)` against `TrustStore` + rate limits (§6.4).
    #[must_use]
    pub fn evaluate_inbound_offer(
        &self,
        peer: EndpointId,
        summary: &OfferSummary,
        pending_total: usize,
        pending_from_peer: usize,
        available_dest_bytes: u64,
        now_unix: u64,
    ) -> (PolicyDecision, String, bool) {
        let mut guard = self.lock();
        if guard.trust.revocations().revoked_devices.contains(&peer) {
            return (PolicyDecision::DropSilent, encode_hex(&peer[..8]), false);
        }

        let (snapshot, label, fully_trusted) =
            if let Some(contact) = guard.trust.find_by_device(&peer) {
                let auto_accept = match &contact.trust {
                    TrustMode::AutoAccept {
                        max_bytes,
                        allowed_extensions,
                        dest_dir,
                    } => Some(AutoAcceptRule {
                        max_bytes: *max_bytes,
                        allowed_extensions: allowed_extensions.clone(),
                        dest_dir: dest_dir.clone(),
                    }),
                    _ => None,
                };
                let snap = PeerTrustSnapshot {
                    is_known: true,
                    is_blocked_or_revoked: matches!(contact.trust, TrustMode::Block),
                    fully_trusted: contact.fully_trusted,
                    auto_accept,
                };
                (snap, contact.handle(), contact.fully_trusted)
            } else {
                (PeerTrustSnapshot::default(), encode_hex(&peer[..8]), false)
            };

        let hour_utc = u8::try_from((now_unix / 3600) % 24).unwrap_or(0);
        let cfg = guard.policy_config.clone();
        let decision = evaluate_offer_policy(
            &PolicyEvalInput {
                peer,
                summary,
                trust: &snapshot,
                pending_total,
                pending_from_peer,
                available_dest_bytes,
                hour_utc,
                config: &cfg,
                now_unix,
            },
            &mut guard.unknown_limiter,
        );
        (decision, label, fully_trusted)
    }

    /// Returns the custom `AutoAccept` destination directory configured for `peer`, if any.
    #[must_use]
    pub fn auto_accept_dest_dir(&self, peer: &EndpointId) -> Option<PathBuf> {
        let guard = self.lock();
        let contact = guard.trust.find_by_device(peer)?;
        match &contact.trust {
            TrustMode::AutoAccept {
                dest_dir: Some(dir),
                ..
            } if !dir.trim().is_empty() => Some(PathBuf::from(dir)),
            _ => None,
        }
    }

    /// Returns sender label and `fully_trusted` status for a known device endpoint.
    #[must_use]
    pub fn peer_quarantine_meta(&self, peer: &EndpointId) -> (String, bool) {
        let guard = self.lock();
        match guard.trust.find_by_device(peer) {
            Some(c) => (c.handle(), c.fully_trusted),
            None => (encode_hex(&peer[..8]), false),
        }
    }

    /// Formats a tracked [`arc_core::OfferRecord`] into IPC [`OfferItem`].
    #[must_use]
    pub fn format_offer_item(&self, rec: &arc_core::OfferRecord) -> OfferItem {
        let (from_label, _) = self.peer_quarantine_meta(&rec.peer);
        OfferItem {
            offer_id: encode_hex(&rec.summary.offer_id),
            from_label,
            from_endpoint: encode_hex(&rec.peer),
            file_count: rec.summary.file_count,
            total_bytes: rec.summary.total_bytes,
            top_names: rec.summary.top_names.clone(),
            note: rec.summary.note.clone(),
            state: rec.state.label().to_owned(),
            expires_at_unix: rec.summary.expires_at_unix,
        }
    }
}
