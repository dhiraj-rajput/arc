//! Multi-channel notification fan-out and first-answer-wins dismissal (`F02`).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use tokio::sync::Mutex;
use tokio::task::JoinSet;

use crate::types::{DispatchReport, NotificationAction, NotificationPayload, Notifier};

const MAX_TRACKED_OFFERS: usize = 256;

type ActiveAlerts = Vec<(Arc<dyn Notifier>, String)>;

struct BoundedMap<V> {
    entries: HashMap<[u8; 16], V>,
    order: VecDeque<[u8; 16]>,
}

impl<V> Default for BoundedMap<V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

impl<V> BoundedMap<V> {
    fn insert(&mut self, key: [u8; 16], value: V) {
        if let Some(existing) = self.entries.get_mut(&key) {
            *existing = value;
            return;
        }
        while self.entries.len() >= MAX_TRACKED_OFFERS {
            let Some(oldest) = self.order.pop_front() else {
                self.entries.clear();
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(key);
        self.entries.insert(key, value);
    }

    fn contains_key(&self, key: &[u8; 16]) -> bool {
        self.entries.contains_key(key)
    }

    fn remove(&mut self, key: &[u8; 16]) -> Option<V> {
        let removed = self.entries.remove(key);
        if removed.is_some() {
            self.order.retain(|k| k != key);
        }
        removed
    }
}

/// Multi-channel coordinator delivering alerts across enabled channels and dismissing peers on first answer (`F02`).
#[derive(Default)]
pub struct NotificationRouter {
    channels: Vec<Arc<dyn Notifier>>,
    active_by_offer: Mutex<BoundedMap<ActiveAlerts>>,
    resolved_offers: Mutex<BoundedMap<NotificationAction>>,
}

impl std::fmt::Debug for NotificationRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificationRouter")
            .field("channel_count", &self.channels.len())
            .finish_non_exhaustive()
    }
}

impl NotificationRouter {
    /// Creates a router backed by `channels`.
    #[must_use]
    pub fn new(channels: Vec<Arc<dyn Notifier>>) -> Self {
        Self {
            channels,
            active_by_offer: Mutex::new(BoundedMap::default()),
            resolved_offers: Mutex::new(BoundedMap::default()),
        }
    }

    /// Fans out `payload` to every registered channel concurrently without failing when
    /// an individual desktop backend is absent (`H03`–`H05`).
    pub async fn dispatch(&self, payload: &NotificationPayload) -> DispatchReport {
        let offer_id = match payload {
            NotificationPayload::IncomingOffer { offer_id, .. } => Some(*offer_id),
            _ => None,
        };

        let mut tasks = JoinSet::new();
        for (idx, ch) in self.channels.iter().enumerate() {
            let ch = Arc::clone(ch);
            let payload_clone = payload.clone();
            tasks.spawn(async move {
                let res = ch.notify(&payload_clone).await;
                (idx, ch, res)
            });
        }

        let mut results = Vec::with_capacity(self.channels.len());
        while let Some(joined) = tasks.join_next().await {
            if let Ok(item) = joined {
                results.push(item);
            }
        }
        results.sort_by_key(|(idx, _, _)| *idx);

        let mut report = DispatchReport::default();
        let mut active_entries: ActiveAlerts = Vec::new();
        for (_, ch, res) in results {
            match res {
                Ok(delivered) => {
                    if offer_id.is_some() {
                        active_entries.push((ch, delivered.external_id.clone()));
                    }
                    report.delivered.push(delivered);
                }
                Err(err) => {
                    report.degraded.push(format!("{}: {err}", ch.id()));
                }
            }
        }

        if let Some(oid) = offer_id
            && !active_entries.is_empty()
        {
            let mut active = self.active_by_offer.lock().await;
            active.insert(oid, active_entries);
        }

        report
    }

    /// Resolves `offer_id` with first-answer-wins semantics (`F02`), dismissing alerts on all other channels.
    /// Returns `true` for the winning resolution and `false` if a duplicate answer arrived afterwards.
    pub async fn resolve_offer_action(&self, action: NotificationAction) -> bool {
        let offer_id = match action {
            NotificationAction::Accept { offer_id } | NotificationAction::Decline { offer_id } => {
                offer_id
            }
            NotificationAction::OpenDetails { .. } | NotificationAction::Dismissed { .. } => {
                return false;
            }
        };

        {
            let mut resolved = self.resolved_offers.lock().await;
            if resolved.contains_key(&offer_id) {
                return false;
            }
            resolved.insert(offer_id, action);
        }

        let alerts = {
            let mut active = self.active_by_offer.lock().await;
            active.remove(&offer_id).unwrap_or_default()
        };

        let mut dismiss_tasks = JoinSet::new();
        for (ch, ext_id) in alerts {
            dismiss_tasks.spawn(async move {
                let _ = ch.dismiss(&ext_id).await;
            });
        }
        while dismiss_tasks.join_next().await.is_some() {}
        true
    }
}
