//! Wire protocol constants, caps, and capability flags for Arc (`arc/1`).

/// ALPN identifier for the Arc v1 control/transfer protocol.
pub const ALPN: &[u8] = b"arc/1";

/// Protocol version number carried in [`crate::WireMessage::Hello`].
pub const PROTOCOL_VERSION: u16 = 1;

/// Maximum serialized wire frame size in bytes (1 MiB).
pub const MAX_FRAME_BYTES: usize = 1_048_576;

/// Maximum byte length of a file name, top name, or device name.
pub const MAX_NAME_BYTES: usize = 512;

/// Maximum byte length of an offer note or decline reason.
pub const MAX_NOTE_BYTES: usize = 256;

/// Maximum number of manifest entries permitted in a single offer or selection.
pub const MAX_MANIFEST_ENTRIES: usize = 1_000_000;

/// Maximum number of preview names carried in [`crate::OfferSummary::top_names`].
pub const MAX_TOP_NAMES: usize = 5;

/// Maximum serialized `CPace` wire share byte length in pairing frames.
pub const MAX_PAIRING_MSG_BYTES: usize = 256;

/// Maximum serialized `DeviceRecord` payload size in pairing frames.
pub const MAX_DEVICE_RECORD_BYTES: usize = 2048;

/// Capability bit: receiver supports selective file acceptance.
pub const CAP_SELECTIVE: u64 = 1 << 0;

/// Capability bit: peer supports resumable verified streaming.
pub const CAP_RESUME: u64 = 1 << 1;

/// Capability bit: peer supports multi-file folder transfers.
pub const CAP_MULTI_FILE: u64 = 1 << 2;

/// Capability bit: peer supports long-term Ed25519 identities and signed device records.
pub const CAP_IDENTITY: u64 = 1 << 3;

/// Capability bit: peer supports `CPace` balanced-PAKE pairing frames.
pub const CAP_PAIRING: u64 = 1 << 4;

/// Mask of capability bits recognized by this version of `arc-proto`.
pub const KNOWN_CAPABILITIES: u64 =
    CAP_SELECTIVE | CAP_RESUME | CAP_MULTI_FILE | CAP_IDENTITY | CAP_PAIRING;
