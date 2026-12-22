//! Trait boundaries decoupling `arc-core` from concrete networking, disk, clock, and UI implementations.

mod events;
mod sys;

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use arc_proto::{OfferSummary, Ticket, WireMessage};
use arc_safety::ScannedFile;
use arc_storage::HistoryFile;

use crate::error::CoreError;

pub use events::{CoreEvent, EventSink};
pub use sys::{Clock, Fs, RealFs, SystemClock};

/// Object-safe boxed future with a `Send` bound for async trait methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 32-byte peer endpoint public key / identifier.
pub type EndpointId = [u8; 32];

/// 32-byte BLAKE3 manifest/content root hash.
pub type RootHash = [u8; 32];

/// 16-byte random offer identifier.
pub type OfferId = [u8; 16];

/// Health status reported by a `doctor_probe` check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStatus {
    /// Check passed cleanly.
    Ok,
    /// Non-fatal warning condition.
    Warn,
    /// Fatal connectivity or environment failure.
    Fail,
}

/// Single diagnostic fact reported by [`Transport::doctor_probe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeCheck {
    /// Machine-readable check name.
    pub name: String,
    /// Check outcome.
    pub status: ProbeStatus,
    /// Human-readable detail string.
    pub detail: String,
}

/// Result of staging/serving local files on the [`DataPlane`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedShare {
    /// BLAKE3 root hash of the prepared content/manifest.
    pub root_hash: RootHash,
    /// Total byte length across all selected files.
    pub total_bytes: u64,
    /// Total number of files included in the share.
    pub file_count: u64,
    /// Primary display file or folder name.
    pub primary_name: String,
}

/// Result of fetching a ticket or accepted offer via the [`DataPlane`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchResult {
    /// Verified BLAKE3 root hash returned by the data plane.
    pub root_hash: RootHash,
    /// Destination directory where files were published.
    pub out_dir: PathBuf,
    /// Number of files written.
    pub files_received: u64,
    /// Total bytes written.
    pub bytes_received: u64,
    /// Final on-disk location and digest of every file written.
    pub files: Vec<HistoryFile>,
}

/// Control-plane networking abstraction (implemented over `iroh` outside `arc-core`).
pub trait Transport: Send + Sync {
    /// Returns the local node's 32-byte endpoint identifier.
    fn endpoint_id(&self) -> EndpointId;

    /// Returns `true` when this transport is configured for LAN-only operation.
    fn is_lan_only(&self) -> bool {
        false
    }

    /// Sends a control-plane [`WireMessage`] to `peer`.
    fn send_wire(
        &self,
        peer: EndpointId,
        message: WireMessage,
        lan_only: bool,
    ) -> BoxFuture<'_, Result<(), CoreError>>;

    /// Sends an offer acceptance reply to `peer`.
    fn accept_offer(
        &self,
        peer: EndpointId,
        offer_id: OfferId,
        selection: Option<Vec<usize>>,
    ) -> BoxFuture<'_, Result<(), CoreError>>;

    /// Probes network interfaces, discovery, and relay reachability.
    fn doctor_probe(&self) -> BoxFuture<'_, Result<Vec<ProbeCheck>, CoreError>>;
}

/// Receives the number of payload bytes a running fetch holds so far, including bytes kept
/// from an earlier attempt. Called repeatedly, also while nothing new arrives.
pub type ProgressFn<'a> = &'a (dyn Fn(u64) + Send + Sync);

/// Payload transfer abstraction (implemented by `iroh-blobs` or `arc-stripe` outside `arc-core`).
pub trait DataPlane: Send + Sync {
    /// Prepares and serves a scanned set of files, returning root hash and totals.
    fn send_file(
        &self,
        files: Vec<ScannedFile>,
        lan_only: bool,
    ) -> BoxFuture<'_, Result<PreparedShare, CoreError>>;

    /// Fetches and verifies payload referenced by `ticket` into `out_dir`.
    fn fetch_by_ticket<'a>(
        &'a self,
        ticket: Ticket,
        out_dir: PathBuf,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<FetchResult, CoreError>>;

    /// Fetches and verifies an accepted peer offer into `out_dir`.
    fn fetch_offer<'a>(
        &'a self,
        peer: EndpointId,
        summary: OfferSummary,
        selection: Option<Vec<usize>>,
        out_dir: PathBuf,
        progress: ProgressFn<'a>,
    ) -> BoxFuture<'a, Result<FetchResult, CoreError>>;

    /// Revokes/unpublishes a previously staged outbound share upon cancellation.
    fn revoke_share(&self, _root_hash: [u8; 32]) -> BoxFuture<'_, Result<(), CoreError>> {
        Box::pin(async { Ok(()) })
    }
}
