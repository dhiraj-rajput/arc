//! Sender-side `--approve` authorization gate for incoming blob downloads.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use arc_core::EndpointId;
use tokio::sync::oneshot;

/// Maximum time a peer download waits for sender approval before timing out.
const APPROVAL_WAIT_TIMEOUT: Duration = Duration::from_secs(120);

/// Public snapshot of a share awaiting sender approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApproval {
    /// BLAKE3 root hash of the `--approve` share.
    pub root_hash: [u8; 32],
    /// Transfer ID (`hex(root_hash[..16])`).
    pub transfer_id: String,
    /// Remote peer endpoint IDs currently waiting to download this share.
    pub waiting_peers: Vec<EndpointId>,
}

#[derive(Debug)]
enum GateState {
    Pending {
        waiting_peers: Vec<EndpointId>,
        waiters: Vec<oneshot::Sender<bool>>,
    },
    Approved,
    Denied,
}

/// Thread-safe registry governing shares created with `--approve`.
#[derive(Debug, Default)]
pub struct ApprovalRegistry {
    gates: Mutex<HashMap<[u8; 32], GateState>>,
}

impl ApprovalRegistry {
    /// Marks `root_hash` as requiring explicit sender approval before download starts.
    pub fn require(&self, root_hash: [u8; 32]) {
        let mut guard = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        guard.insert(
            root_hash,
            GateState::Pending {
                waiting_peers: Vec::new(),
                waiters: Vec::new(),
            },
        );
    }

    /// Resolves a gated share (`allow == true` permits waiting and future downloads; `false` rejects).
    ///
    /// Returns `true` when `root_hash` was tracked in the registry.
    pub fn respond(&self, root_hash: [u8; 32], allow: bool) -> bool {
        let waiters = {
            let mut guard = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(prev) = guard.remove(&root_hash) else {
                return false;
            };
            guard.insert(
                root_hash,
                if allow {
                    GateState::Approved
                } else {
                    GateState::Denied
                },
            );
            match prev {
                GateState::Pending { waiters, .. } => waiters,
                GateState::Approved | GateState::Denied => Vec::new(),
            }
        };
        for tx in waiters {
            let _ = tx.send(allow);
        }
        true
    }

    /// Resolves a gated share by transfer ID prefix (`hex(root_hash[..16])`) or full 64-hex hash.
    pub fn respond_by_id(&self, id_hex: &str, allow: bool) -> Option<[u8; 32]> {
        let target = id_hex.trim().to_ascii_lowercase();
        let matched = {
            let guard = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
            guard
                .keys()
                .find(|hash| {
                    let full = arc_core::encode_hex(*hash);
                    let short = arc_core::encode_hex(&hash[..16]);
                    full == target || short == target
                })
                .copied()
        }?;
        self.respond(matched, allow);
        Some(matched)
    }

    /// Removes any approval gate associated with `root_hash` (e.g., on share revocation).
    pub fn clear(&self, root_hash: &[u8; 32]) {
        let waiters = {
            let mut guard = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
            match guard.remove(root_hash) {
                Some(GateState::Pending { waiters, .. }) => waiters,
                _ => Vec::new(),
            }
        };
        for tx in waiters {
            let _ = tx.send(false);
        }
    }

    /// Lists all shares currently waiting for sender approval.
    #[must_use]
    pub fn list_pending(&self) -> Vec<PendingApproval> {
        let guard = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .iter()
            .filter_map(|(root_hash, state)| match state {
                GateState::Pending { waiting_peers, .. } => Some(PendingApproval {
                    root_hash: *root_hash,
                    transfer_id: arc_core::encode_hex(&root_hash[..16]),
                    waiting_peers: waiting_peers.clone(),
                }),
                GateState::Approved | GateState::Denied => None,
            })
            .collect()
    }

    /// Checks whether `root_hash` is allowed to be served to `peer`, awaiting sender approval
    /// if the share is gated and still pending.
    pub async fn authorize(&self, root_hash: &[u8; 32], peer: Option<EndpointId>) -> bool {
        let rx = {
            let mut guard = self.gates.lock().unwrap_or_else(PoisonError::into_inner);
            match guard.get_mut(root_hash) {
                None | Some(GateState::Approved) => return true,
                Some(GateState::Denied) => return false,
                Some(GateState::Pending {
                    waiting_peers,
                    waiters,
                }) => {
                    if let Some(p) = peer
                        && !waiting_peers.contains(&p)
                    {
                        waiting_peers.push(p);
                    }
                    let (tx, rx) = oneshot::channel();
                    waiters.push(tx);
                    rx
                }
            }
        };

        matches!(
            tokio::time::timeout(APPROVAL_WAIT_TIMEOUT, rx).await,
            Ok(Ok(true))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn approval_gate_blocks_until_sender_responds() {
        let reg = Arc::new(ApprovalRegistry::default());
        let hash = [0x5A; 32];
        reg.require(hash);
        assert_eq!(reg.list_pending().len(), 1);

        let reg_bg = Arc::clone(&reg);
        let waiter = tokio::spawn(async move { reg_bg.authorize(&hash, Some([0x11; 32])).await });

        tokio::time::sleep(Duration::from_millis(20)).await;
        let tid = arc_core::encode_hex(&hash[..16]);
        assert!(reg.respond_by_id(&tid, true).is_some());
        assert!(waiter.await.is_ok_and(|ok| ok));
        assert_eq!(reg.list_pending().len(), 0);
    }

    #[tokio::test]
    async fn approval_gate_denies_when_rejected() {
        let reg = ApprovalRegistry::default();
        let hash = [0x99; 32];
        reg.require(hash);
        assert!(reg.respond(hash, false));
        assert!(!reg.authorize(&hash, None).await);
    }
}
