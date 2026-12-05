//! Share ticket encoding and CRC32-verified decoding (`arc1_<hex>`).

use std::fmt::Write as _;

use crate::error::ProtoError;
use crate::types::MAX_NAME_BYTES;

/// Prefix for v1 share tickets.
pub const TICKET_PREFIX: &str = "arc1_";

/// Default peer clock-skew tolerance in seconds (1 hour, §10.3 `E17`).
pub const DEFAULT_CLOCK_SKEW_SECS: u64 = 3_600;

/// Fixed binary header size before `file_name` and trailing CRC32:
/// `endpoint_id (32) + root_hash (32) + total_bytes (8) + expires_at_unix (8) + name_len (2)`.
const HEADER_BYTES: usize = 32 + 32 + 8 + 8 + 2;
const CRC_BYTES: usize = 4;
const MIN_TICKET_BYTES: usize = HEADER_BYTES + CRC_BYTES;
const MAX_TICKET_BYTES: usize = MIN_TICKET_BYTES + MAX_NAME_BYTES;

/// Self-contained one-off transfer ticket (`arc1_<hex>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    /// Sender's 32-byte endpoint public key / ID.
    pub endpoint_id: [u8; 32],
    /// BLAKE3 root hash of the shared content.
    pub root_hash: [u8; 32],
    /// Display file name (capped at `MAX_NAME_BYTES`).
    pub file_name: String,
    /// Total byte length of the offered payload.
    pub total_bytes: u64,
    /// Ticket expiration timestamp in Unix seconds.
    pub expires_at_unix: u64,
}

impl Ticket {
    /// Encodes this ticket as `"arc1_<hex>"` with a trailing CRC32 checksum.
    pub fn encode(&self) -> Result<String, ProtoError> {
        let name_bytes = self.file_name.as_bytes();
        if name_bytes.len() > MAX_NAME_BYTES {
            return Err(ProtoError::StringTooLong {
                field: "file_name",
                len: name_bytes.len(),
                max: MAX_NAME_BYTES,
            });
        }
        let name_len = u16::try_from(name_bytes.len()).map_err(|_| ProtoError::StringTooLong {
            field: "file_name",
            len: name_bytes.len(),
            max: MAX_NAME_BYTES,
        })?;

        let payload_len = HEADER_BYTES
            .checked_add(name_bytes.len())
            .ok_or(ProtoError::InvalidLength)?;
        let total_len = payload_len
            .checked_add(CRC_BYTES)
            .ok_or(ProtoError::InvalidLength)?;

        let mut buf = Vec::with_capacity(total_len);
        buf.extend_from_slice(&self.endpoint_id);
        buf.extend_from_slice(&self.root_hash);
        buf.extend_from_slice(&self.total_bytes.to_be_bytes());
        buf.extend_from_slice(&self.expires_at_unix.to_be_bytes());
        buf.extend_from_slice(&name_len.to_be_bytes());
        buf.extend_from_slice(name_bytes);

        let crc = crc32fast::hash(&buf);
        buf.extend_from_slice(&crc.to_be_bytes());

        let hex_cap = TICKET_PREFIX
            .len()
            .checked_add(total_len.checked_mul(2).ok_or(ProtoError::InvalidLength)?)
            .ok_or(ProtoError::InvalidLength)?;
        let mut out = String::with_capacity(hex_cap);
        out.push_str(TICKET_PREFIX);
        for byte in &buf {
            let _ = write!(&mut out, "{byte:02x}");
        }
        Ok(out)
    }

    /// Decodes an `"arc1_<hex>"` ticket string, verifying checksum, bounds, UTF-8, and expiry.
    ///
    /// A ticket is treated as expired when `now_unix >= expires_at_unix`.
    pub fn decode(encoded: &str, now_unix: u64) -> Result<Self, ProtoError> {
        Self::decode_with_skew(encoded, now_unix, 0)
    }

    /// Decodes an `"arc1_<hex>"` ticket string while tolerating up to `max_skew_secs` of peer clock skew (`E17`).
    ///
    /// A ticket is treated as expired when `now_unix >= expires_at_unix.saturating_add(max_skew_secs)`.
    pub fn decode_with_skew(
        encoded: &str,
        now_unix: u64,
        max_skew_secs: u64,
    ) -> Result<Self, ProtoError> {
        let hex_part = encoded
            .strip_prefix(TICKET_PREFIX)
            .ok_or(ProtoError::InvalidPrefix)?;

        if !hex_part.len().is_multiple_of(2) {
            return Err(ProtoError::InvalidLength);
        }
        let byte_len = hex_part.len() >> 1;
        if !(MIN_TICKET_BYTES..=MAX_TICKET_BYTES).contains(&byte_len) {
            return Err(ProtoError::InvalidLength);
        }

        let bytes = decode_hex(hex_part, byte_len)?;
        let payload_end = bytes
            .len()
            .checked_sub(CRC_BYTES)
            .ok_or(ProtoError::InvalidLength)?;
        let (payload, crc_slice) = bytes.split_at(payload_end);

        let expected_crc = crc32fast::hash(payload);
        let crc_arr: [u8; 4] = crc_slice
            .try_into()
            .map_err(|_| ProtoError::InvalidLength)?;
        if u32::from_be_bytes(crc_arr) != expected_crc {
            return Err(ProtoError::BadChecksum);
        }

        let endpoint_slice = payload.get(0..32).ok_or(ProtoError::InvalidLength)?;
        let root_slice = payload.get(32..64).ok_or(ProtoError::InvalidLength)?;
        let total_slice = payload.get(64..72).ok_or(ProtoError::InvalidLength)?;
        let expiry_slice = payload.get(72..80).ok_or(ProtoError::InvalidLength)?;
        let name_len_slice = payload.get(80..82).ok_or(ProtoError::InvalidLength)?;

        let endpoint_id: [u8; 32] = endpoint_slice
            .try_into()
            .map_err(|_| ProtoError::InvalidLength)?;
        let root_hash: [u8; 32] = root_slice
            .try_into()
            .map_err(|_| ProtoError::InvalidLength)?;
        let total_bytes = u64::from_be_bytes(
            total_slice
                .try_into()
                .map_err(|_| ProtoError::InvalidLength)?,
        );
        let expires_at_unix = u64::from_be_bytes(
            expiry_slice
                .try_into()
                .map_err(|_| ProtoError::InvalidLength)?,
        );
        let name_len = usize::from(u16::from_be_bytes(
            name_len_slice
                .try_into()
                .map_err(|_| ProtoError::InvalidLength)?,
        ));

        if name_len > MAX_NAME_BYTES {
            return Err(ProtoError::InvalidLength);
        }
        let expected_payload_len = HEADER_BYTES
            .checked_add(name_len)
            .ok_or(ProtoError::InvalidLength)?;
        if payload.len() != expected_payload_len {
            return Err(ProtoError::InvalidLength);
        }

        let name_bytes = payload
            .get(HEADER_BYTES..)
            .ok_or(ProtoError::InvalidLength)?;
        let file_name = std::str::from_utf8(name_bytes)
            .map_err(|_| ProtoError::InvalidUtf8)?
            .to_owned();

        if now_unix >= expires_at_unix.saturating_add(max_skew_secs) {
            return Err(ProtoError::Expired);
        }

        Ok(Self {
            endpoint_id,
            root_hash,
            file_name,
            total_bytes,
            expires_at_unix,
        })
    }
}

fn decode_hex(hex: &str, byte_len: usize) -> Result<Vec<u8>, ProtoError> {
    let mut out = Vec::with_capacity(byte_len);
    let (chunks, rem) = hex.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return Err(ProtoError::InvalidLength);
    }
    for &[hi_b, lo_b] in chunks {
        let hi = hex_nibble(hi_b)?;
        let lo = hex_nibble(lo_b)?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

const fn hex_nibble(b: u8) -> Result<u8, ProtoError> {
    match b {
        b'0'..=b'9' => Ok(b.saturating_sub(b'0')),
        b'a'..=b'f' => Ok(b.saturating_sub(b'a').saturating_add(10)),
        b'A'..=b'F' => Ok(b.saturating_sub(b'A').saturating_add(10)),
        _ => Err(ProtoError::InvalidHex),
    }
}
