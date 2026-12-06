#![forbid(unsafe_code)]
//! Long-term Ed25519 identities, signed per-device keys, `CPace` balanced PAKE pairing,
//! trust policies, revocation lists, and OS keyring / `age` encrypted key storage.

pub mod error;
pub mod keys;
pub mod pairing;
pub mod storage;
pub mod trust;

pub use error::IdentityError;
pub use keys::{
    DeviceKeypair, DeviceRecord, IdentityKeypair, export_identity_backup, fingerprint_hex,
    format_handle, import_identity_backup, sanitize_handle_name, short_tag,
};
pub use pairing::{
    CpaceRistrettoProvider, InitiatorStart, InitiatorVerification, MAX_PAIRING_ATTEMPTS,
    PAIRING_SESSION_TIMEOUT_SECS, PAIRING_TTL_SECS, PairingCode, PairingInitiator,
    PairingResponder, PakeProvider, ResponderStepResult, derive_sas_words, render_pairing_uri,
};
#[cfg(any(test, feature = "test-util"))]
pub use storage::MemoryKeyStore;
pub use storage::{
    AgeFileKeyStore, KeyStorage, OpenedKeyStore, OsKeyringStore, check_keyfile_permissions,
    open_key_storage,
};
pub use trust::{
    ContactRecord, DEFAULT_AUTO_ACCEPT_MAX_BYTES, MergeOutcome, RevocationSet, TrustMode,
    TrustStore,
};
