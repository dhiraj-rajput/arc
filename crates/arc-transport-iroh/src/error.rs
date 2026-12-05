//! Error types for `arc-transport-iroh`.

use std::io;
use std::path::PathBuf;

use arc_core::CoreError;
use thiserror::Error;

/// Errors produced by the `iroh` control transport, `iroh-blobs` data plane, or mDNS lookup.
#[derive(Debug, Error)]
pub enum TransportError {
    /// Underlying filesystem or socket I/O error.
    #[error("transport I/O error: {0}")]
    Io(#[from] io::Error),

    /// Wire protocol error.
    #[error(transparent)]
    Proto(#[from] arc_proto::ProtoError),

    /// Filesystem or display safety error.
    #[error(transparent)]
    Safety(#[from] arc_safety::SafetyError),

    /// `iroh` endpoint bind, address, or connection failure.
    #[error("iroh endpoint error: {0}")]
    Endpoint(String),

    /// `iroh-blobs` store, download, or export failure.
    #[error("iroh-blobs error: {0}")]
    Blobs(String),

    /// mDNS address lookup initialization failure.
    #[error("mDNS lookup error: {0}")]
    Mdns(String),

    /// Control or data stream failed or timed out.
    #[error("stream error: {0}")]
    Stream(String),

    /// Transport has already been shut down.
    #[error("transport is shut down")]
    Shutdown,

    /// Invalid destination or source path.
    #[error("invalid path `{path}`: {reason}")]
    InvalidPath {
        /// Path that failed validation.
        path: PathBuf,
        /// Explanation.
        reason: String,
    },
}

impl From<TransportError> for CoreError {
    fn from(err: TransportError) -> Self {
        match err {
            TransportError::Proto(e) => Self::Proto(e),
            TransportError::Safety(e) => Self::Safety(e),
            TransportError::Blobs(msg) => Self::DataPlane(msg),
            other => Self::Transport(other.to_string()),
        }
    }
}
