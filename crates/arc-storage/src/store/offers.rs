//! Pending inbound offers and the offline outbox.

use super::ArcStore;
use crate::error::StorageError;
use crate::models::{PersistedOutboxOffer, PersistedPendingOffer};
use crate::schema::{OUTBOX_TABLE, PENDING_OFFERS_TABLE};
use redb::{ReadableDatabase, ReadableTable};

impl ArcStore {
    /// Persists or updates an inbound pending offer (`v2`, §6.6).
    pub fn upsert_pending_offer(&self, offer: &PersistedPendingOffer) -> Result<(), StorageError> {
        let encoded = serde_json::to_vec(offer)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(PENDING_OFFERS_TABLE)?;
            table.insert(offer.offer_id.as_slice(), encoded.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Lists all persisted inbound pending offers sorted by creation time ascending.
    pub fn list_pending_offers(&self) -> Result<Vec<PersistedPendingOffer>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(PENDING_OFFERS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, val) = entry?;
            let offer: PersistedPendingOffer = serde_json::from_slice(val.value())?;
            out.push(offer);
        }
        out.sort_by_key(|o| o.created_at_unix);
        Ok(out)
    }

    /// Removes a persisted inbound pending offer by `offer_id`.
    pub fn remove_pending_offer(&self, offer_id: &[u8; 16]) -> Result<bool, StorageError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(PENDING_OFFERS_TABLE)?;
            table.remove(offer_id.as_slice())?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Persists or updates an outbound outbox offer (`H01`, `v2`).
    pub fn upsert_outbox_offer(&self, offer: &PersistedOutboxOffer) -> Result<(), StorageError> {
        let encoded = serde_json::to_vec(offer)?;
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(OUTBOX_TABLE)?;
            table.insert(offer.offer_id.as_slice(), encoded.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Lists all persisted outbound outbox offers sorted by next retry time.
    pub fn list_outbox_offers(&self) -> Result<Vec<PersistedOutboxOffer>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(OUTBOX_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (_, val) = entry?;
            let offer: PersistedOutboxOffer = serde_json::from_slice(val.value())?;
            out.push(offer);
        }
        out.sort_by_key(|o| o.next_retry_unix);
        Ok(out)
    }

    /// Lists outbound outbox offers ready to retry at `now_unix` and not yet expired.
    pub fn due_outbox_offers(
        &self,
        now_unix: u64,
    ) -> Result<Vec<PersistedOutboxOffer>, StorageError> {
        Ok(self
            .list_outbox_offers()?
            .into_iter()
            .filter(|o| o.next_retry_unix <= now_unix && now_unix < o.expires_at_unix)
            .collect())
    }

    /// Removes an outbound outbox offer by `offer_id`.
    pub fn remove_outbox_offer(&self, offer_id: &[u8; 16]) -> Result<bool, StorageError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(OUTBOX_TABLE)?;
            table.remove(offer_id.as_slice())?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }
}
