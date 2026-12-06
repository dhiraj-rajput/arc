//! A single offer and the states it moves through.

use super::encode_hex;
use crate::error::CoreError;
use crate::traits::EndpointId;
use arc_proto::OfferSummary;

/// Direction of an offer relative to the local node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferDirection {
    /// Offer created locally and sent to a remote peer.
    Outbound,
    /// Offer received from a remote peer.
    Inbound,
}

/// Lifecycle state of an offer / transfer (§6.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferState {
    /// Locally constructed before queueing.
    Created,
    /// Queued in local outbox awaiting peer delivery.
    Queued,
    /// Control message delivered to peer endpoint.
    Delivered,
    /// Awaiting user or policy decision.
    Pending,
    /// Accepted (all files or a subset of manifest indices).
    Accepted {
        /// Optional manifest index selection (`None` means all files).
        selection: Option<Vec<usize>>,
    },
    /// Declined by receiver with a sanitized reason.
    Declined {
        /// Reason reported by receiver.
        reason: String,
    },
    /// Expired after reaching `expires_at_unix` or evicted on queue cap.
    Expired,
    /// Cancelled by sender before completion.
    Cancelled,
    /// Payload chunks currently transferring.
    Transferring,
    /// Verifying final BLAKE3 digest and sizes before publish.
    Verifying,
    /// Completed and verified successfully.
    Complete,
    /// Failed with a deterministic error reason.
    Failed {
        /// Sanitized failure explanation.
        reason: String,
    },
}

impl OfferState {
    /// Returns a stable static label for this state.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Queued => "queued",
            Self::Delivered => "delivered",
            Self::Pending => "pending",
            Self::Accepted { .. } => "accepted",
            Self::Declined { .. } => "declined",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
            Self::Transferring => "transferring",
            Self::Verifying => "verifying",
            Self::Complete => "complete",
            Self::Failed { .. } => "failed",
        }
    }

    /// Returns `true` if this state is terminal and admits no further transitions.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Declined { .. }
                | Self::Expired
                | Self::Cancelled
                | Self::Complete
                | Self::Failed { .. }
        )
    }

    /// Validates whether `self -> next` is a legal state machine transition.
    #[must_use]
    pub const fn can_transition_to(&self, next: &Self) -> bool {
        match self {
            Self::Created => matches!(
                next,
                Self::Queued | Self::Delivered | Self::Cancelled | Self::Failed { .. }
            ),
            Self::Queued => matches!(
                next,
                Self::Delivered | Self::Expired | Self::Cancelled | Self::Failed { .. }
            ),
            Self::Delivered => matches!(
                next,
                Self::Pending | Self::Expired | Self::Cancelled | Self::Failed { .. }
            ),
            Self::Pending => matches!(
                next,
                Self::Accepted { .. }
                    | Self::Declined { .. }
                    | Self::Expired
                    | Self::Cancelled
                    | Self::Failed { .. }
            ),
            Self::Accepted { .. } => matches!(
                next,
                Self::Transferring | Self::Cancelled | Self::Expired | Self::Failed { .. }
            ),
            Self::Transferring => matches!(
                next,
                Self::Verifying | Self::Cancelled | Self::Failed { .. }
            ),
            Self::Verifying => matches!(next, Self::Complete | Self::Failed { .. }),
            Self::Declined { .. }
            | Self::Expired
            | Self::Cancelled
            | Self::Complete
            | Self::Failed { .. } => false,
        }
    }
}

/// Tracked offer record in [`PendingOfferStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferRecord {
    /// Peer endpoint ID (sender for inbound, receiver for outbound).
    pub peer: EndpointId,
    /// Direction of the offer.
    pub direction: OfferDirection,
    /// Wire offer summary.
    pub summary: OfferSummary,
    /// Current lifecycle state.
    pub state: OfferState,
    /// Creation timestamp (Unix seconds).
    pub created_at_unix: u64,
    /// Last state update timestamp (Unix seconds).
    pub updated_at_unix: u64,
}

impl OfferRecord {
    /// Transitions this record to `next` if valid, returning [`CoreError::InvalidStateTransition`] otherwise.
    pub fn transition(&mut self, next: OfferState, now_unix: u64) -> Result<(), CoreError> {
        if !self.state.can_transition_to(&next) {
            return Err(CoreError::InvalidStateTransition {
                offer_id: encode_hex(&self.summary.offer_id),
                from: self.state.label(),
                to: next.label(),
            });
        }
        self.state = next;
        self.updated_at_unix = now_unix;
        Ok(())
    }
}
