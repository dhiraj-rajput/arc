//! Passphrase-encrypted `age::scrypt` identity backup export and import (`G13`).

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::IdentityError;
use crate::keys::IdentityKeypair;

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct BackupPayload {
    version: u8,
    identity_secret: [u8; 32],
}

/// Exports the long-term identity keypair encrypted with `passphrase` via `age::scrypt` (`G13`).
pub fn export_identity_backup(
    identity: &IdentityKeypair,
    passphrase: &str,
) -> Result<Vec<u8>, IdentityError> {
    if passphrase.is_empty() {
        return Err(IdentityError::PassphraseRequired);
    }
    let payload = BackupPayload {
        version: 1,
        identity_secret: *identity.secret_bytes(),
    };
    let encoded = Zeroizing::new(
        postcard::to_allocvec(&payload).map_err(|e| IdentityError::Serialization(e.to_string()))?,
    );
    let secret = age::secrecy::SecretString::from(passphrase.to_owned());
    let recipient = age::scrypt::Recipient::new(secret);
    age::encrypt(&recipient, &encoded)
        .map_err(|e| IdentityError::Crypto(format!("age backup encrypt failed: {e}")))
}

/// Decrypts and restores an [`IdentityKeypair`] from an `age`-encrypted backup (`G13`).
pub fn import_identity_backup(
    ciphertext: &[u8],
    passphrase: &str,
) -> Result<IdentityKeypair, IdentityError> {
    if passphrase.is_empty() {
        return Err(IdentityError::PassphraseRequired);
    }
    let secret = age::secrecy::SecretString::from(passphrase.to_owned());
    let identity = age::scrypt::Identity::new(secret);
    let plaintext = Zeroizing::new(
        age::decrypt(&identity, ciphertext)
            .map_err(|e| IdentityError::Crypto(format!("age backup decrypt failed: {e}")))?,
    );
    let payload: BackupPayload = postcard::from_bytes(&plaintext)
        .map_err(|e| IdentityError::Serialization(e.to_string()))?;
    if payload.version != 1 {
        return Err(IdentityError::Serialization(format!(
            "unsupported backup version {}",
            payload.version
        )));
    }
    Ok(IdentityKeypair::from_secret_bytes(payload.identity_secret))
}
