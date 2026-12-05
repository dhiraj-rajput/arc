//! Protocol error types for `arc-proto`.

use std::io;
use thiserror::Error;

/// Errors produced while validating, framing, encoding, or decoding `arc-proto` messages and tickets.
#[derive(Debug, Error)]
pub enum ProtoError {
    /// I/O failure on the underlying stream.
    #[error("protocol I/O error: {0}")]
    Io(#[from] io::Error),

    /// Stream ended cleanly or prematurely before a full frame could be read.
    #[error("truncated frame on stream")]
    TruncatedFrame,

    /// Frame length prefix was zero.
    #[error("empty frame (length 0)")]
    EmptyFrame,

    /// Frame length prefix exceeded `MAX_FRAME_BYTES`.
    #[error("frame length {len} exceeds maximum {max}")]
    FrameTooLarge {
        /// Declared byte length of the frame.
        len: usize,
        /// Configured maximum frame size.
        max: usize,
    },

    /// Postcard serialization failed.
    #[error("wire encode error: {0}")]
    Encode(String),

    /// Postcard deserialization failed (including unknown message tags or trailing garbage).
    #[error("wire decode error: {0}")]
    Decode(String),

    /// A string field exceeded its protocol byte cap.
    #[error("field `{field}` length {len} exceeds maximum {max}")]
    StringTooLong {
        /// Name of the offending field.
        field: &'static str,
        /// Actual byte length.
        len: usize,
        /// Maximum allowed byte length.
        max: usize,
    },

    /// A collection or count exceeded its protocol entry cap.
    #[error("field `{field}` count {len} exceeds maximum {max}")]
    TooManyEntries {
        /// Name of the offending field.
        field: &'static str,
        /// Actual count.
        len: u64,
        /// Maximum allowed count.
        max: u64,
    },

    /// Timed out waiting for a complete frame.
    #[error("frame read timed out")]
    Timeout,

    /// Incompatible ALPN identifier during handshake.
    #[error("incompatible ALPN protocol")]
    IncompatibleAlpn,

    /// Incompatible protocol version in `Hello`.
    #[error("incompatible protocol version {got} (expected {expected})")]
    IncompatibleVersion {
        /// Peer's advertised protocol version.
        got: u16,
        /// Local supported protocol version.
        expected: u16,
    },

    /// Ticket string did not start with `arc1_`.
    #[error("invalid ticket prefix (expected `arc1_`)")]
    InvalidPrefix,

    /// Ticket hex payload had an invalid length or malformed length field.
    #[error("invalid ticket length")]
    InvalidLength,

    /// Ticket payload contained non-hexadecimal characters.
    #[error("invalid hex encoding in ticket")]
    InvalidHex,

    /// Ticket CRC32 checksum verification failed.
    #[error("bad ticket checksum")]
    BadChecksum,

    /// Ticket has expired relative to the current time.
    #[error("ticket has expired")]
    Expired,

    /// Ticket file name was not valid UTF-8.
    #[error("invalid UTF-8 in ticket")]
    InvalidUtf8,
}
