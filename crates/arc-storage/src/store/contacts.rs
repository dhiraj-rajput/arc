//! Contacts and revocations.

use super::ArcStore;
use crate::error::StorageError;
use crate::models::ContactBlobEntry;
use crate::schema::{CONTACTS_TABLE, REVOCATIONS_TABLE};
use redb::{ReadableDatabase, ReadableTable};

impl ArcStore {
    /// Inserts or updates a serialized contact blob keyed by `identity_pub` (`v2`).
    pub fn upsert_contact_blob(
        &self,
        identity_pub: &[u8; 32],
        blob: &[u8],
    ) -> Result<(), StorageError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(CONTACTS_TABLE)?;
            table.insert(identity_pub.as_slice(), blob)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Lists all serialized contact blobs (`v2`).
    pub fn list_contact_blobs(&self) -> Result<Vec<ContactBlobEntry>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(CONTACTS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (k, v) = entry?;
            if let Ok(key) = <[u8; 32]>::try_from(k.value()) {
                out.push((key, v.value().to_vec()));
            }
        }
        Ok(out)
    }

    /// Deletes a contact blob by `identity_pub`, returning `true` if present (`v2`).
    pub fn remove_contact_blob(&self, identity_pub: &[u8; 32]) -> Result<bool, StorageError> {
        let write_txn = self.db.begin_write()?;
        let removed = {
            let mut table = write_txn.open_table(CONTACTS_TABLE)?;
            table.remove(identity_pub.as_slice())?.is_some()
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Records a revoked long-term identity public key (`G10`, `v2`).
    pub fn add_revoked_identity(&self, identity_pub: &[u8; 32]) -> Result<(), StorageError> {
        self.insert_revocation(0, identity_pub)
    }

    /// Returns `true` when `identity_pub` is marked revoked (`G10`).
    pub fn is_identity_revoked(&self, identity_pub: &[u8; 32]) -> Result<bool, StorageError> {
        self.has_revocation(0, identity_pub)
    }

    /// Records a revoked individual device public key (`G14`, `v2`).
    pub fn add_revoked_device(&self, device_pub: &[u8; 32]) -> Result<(), StorageError> {
        self.insert_revocation(1, device_pub)
    }

    /// Returns `true` when `device_pub` is marked revoked (`G14`).
    pub fn is_device_revoked(&self, device_pub: &[u8; 32]) -> Result<bool, StorageError> {
        self.has_revocation(1, device_pub)
    }

    /// Lists all revoked long-term identity keys (`G10`).
    pub fn list_revoked_identities(&self) -> Result<Vec<[u8; 32]>, StorageError> {
        self.list_revocations_by_kind(0)
    }

    /// Lists all revoked device keys (`G14`).
    pub fn list_revoked_devices(&self) -> Result<Vec<[u8; 32]>, StorageError> {
        self.list_revocations_by_kind(1)
    }

    fn insert_revocation(&self, kind: u8, key: &[u8; 32]) -> Result<(), StorageError> {
        let mut compound = [0u8; 33];
        compound[0] = kind;
        compound[1..].copy_from_slice(key);
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(REVOCATIONS_TABLE)?;
            table.insert(compound.as_slice(), 1)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    fn has_revocation(&self, kind: u8, key: &[u8; 32]) -> Result<bool, StorageError> {
        let mut compound = [0u8; 33];
        compound[0] = kind;
        compound[1..].copy_from_slice(key);
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(REVOCATIONS_TABLE)?;
        Ok(table.get(compound.as_slice())?.is_some())
    }

    fn list_revocations_by_kind(&self, kind: u8) -> Result<Vec<[u8; 32]>, StorageError> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(REVOCATIONS_TABLE)?;
        let mut out = Vec::new();
        for entry in table.iter()? {
            let (k, _) = entry?;
            let raw = k.value();
            if raw.len() == 33
                && raw[0] == kind
                && let Ok(key) = <[u8; 32]>::try_from(&raw[1..])
            {
                out.push(key);
            }
        }
        Ok(out)
    }
}
