//! Error types for identity keys, storage, `CPace` pairing, and trust verification.

use thiserror::Error;

/// Errors returned by `arc-identity` operations.
#[derive(Debug, Error)]
pub enum IdentityError {
    /// Cryptographic key generation, signature, or PAKE exchange failed.
    #[error("cryptographic operation failed: {0}")]
    Crypto(String),

    /// Device record signature did not verify against the claimed identity key (`G09`).
    #[error("forged or invalid device record signature")]
    ForgedDeviceRecord,

    /// Pairing code has expired after its 5-minute lifetime (`G03`).
    #[error("pairing code has expired")]
    PairingExpired,

    /// Pairing code was already consumed by a completed session (`G02`).
    #[error("pairing code has already been used")]
    PairingAlreadyUsed,

    /// Pairing code failed verification too many times and was burned (`G01`).
    #[error("pairing code burned after {attempts} failed attempts")]
    PairingBurned {
        /// Number of failed attempts reached before burning the code.
        attempts: u8,
    },

    /// Another pairing attempt is already active for this code (`G05`).
    #[error("pairing session is already in progress for this code")]
    PairingBusy,

    /// Key confirmation MAC or pairing code did not match (`G01`).
    #[error("pairing authentication failed (wrong code or mismatched transcript)")]
    PairingAuthFailed,

    /// User rejected the short authentication string (SAS) comparison (`G15`).
    #[error("short authentication string mismatch; pairing aborted without saving contact")]
    SasMismatch,

    /// Target identity has been revoked (`G10`).
    #[error("identity {fingerprint} is revoked")]
    IdentityRevoked {
        /// Hex fingerprint of the revoked identity.
        fingerprint: String,
    },

    /// Target device has been revoked (`G14`).
    #[error("device {device_fingerprint} is revoked")]
    DeviceRevoked {
        /// Hex fingerprint of the revoked device.
        device_fingerprint: String,
    },

    /// Handle syntax or target lookup was invalid or ambiguous (`G06`).
    #[error("contact lookup failed: {0}")]
    ContactLookup(String),

    /// Key storage file permissions were broader than `0600` (`G11`).
    #[error("insecure key file permissions on {path}; run: chmod 600 {path}")]
    InsecureKeyPermissions {
        /// Path with overly permissive mode.
        path: String,
    },

    /// Headless start lacked an unlocked keyring and an explicit passphrase (`G12`).
    #[error(
        "OS keyring unavailable and no passphrase provided; set ARC_KEY_PASSPHRASE (or ARC_INSECURE_DEV_KEY=1 for throwaway test setups)"
    )]
    PassphraseRequired,

    /// Stored keyfile was corrupted, empty, or encrypted with a different passphrase (`G11`).
    #[error("failed to unlock key store at {path}: {reason}")]
    KeyStoreCorrupt {
        /// Location of the key store.
        path: String,
        /// Underlying failure explanation.
        reason: String,
    },

    /// OS keyring backend error (`G12`).
    #[error("OS keyring error: {0}")]
    Keyring(String),

    /// Serialization or deserialization error.
    #[error("serialization error: {0}")]
    Serialization(String),

    /// Filesystem I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
