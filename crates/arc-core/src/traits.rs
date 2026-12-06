//! Trait boundaries decoupling `arc-core` from concrete networking, disk, clock, and UI implementations.

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use arc_proto::{OfferSummary, Ticket, WireMessage};
use arc_safety::{ScanOptions, ScannedFile, is_dir_read_only, scan_sender_path_with_opts};
use arc_storage::HistoryFile;

use crate::error::CoreError;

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

/// Sanitized lifecycle events emitted by [`crate::ArcEngine`] to an [`EventSink`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreEvent {
    /// An incoming offer passed validation and entered the pending queue.
    OfferReceived {
        /// Unique offer identifier.
        offer_id: OfferId,
        /// Remote sender's endpoint ID.
        from: EndpointId,
        /// Number of files in the offer.
        file_count: u64,
        /// Total payload size in bytes.
        total_bytes: u64,
        /// Up to 5 sanitized preview names.
        top_names: Vec<String>,
        /// Optional sanitized note.
        note: Option<String>,
        /// Expiration timestamp in Unix seconds.
        expires_at_unix: u64,
    },
    /// An offer transitioned to a new lifecycle state.
    OfferStateChanged {
        /// Unique offer identifier.
        offer_id: OfferId,
        /// New state label.
        state: &'static str,
        /// Optional sanitized reason/detail.
        reason: Option<String>,
    },
    /// Progress or phase update for an active transfer.
    TransferProgress {
        /// Transfer identifier string.
        transfer_id: String,
        /// Current state label.
        state: &'static str,
        /// Bytes transferred so far.
        bytes_transferred: u64,
        /// Expected total bytes.
        total_bytes: u64,
    },
    /// Transfer verified and published cleanly.
    TransferComplete {
        /// Transfer identifier string.
        transfer_id: String,
        /// Number of files received.
        files_received: u64,
        /// Total bytes received.
        bytes_received: u64,
    },
    /// Transfer failed with a sanitized error message.
    TransferFailed {
        /// Transfer identifier string.
        transfer_id: String,
        /// Failure explanation.
        reason: String,
    },
}

/// Deterministic clock abstraction returning Unix epoch seconds (`u64`).
pub trait Clock: Send + Sync {
    /// Returns the current timestamp in seconds since the Unix epoch.
    fn now_unix(&self) -> u64;
}

/// System wall-clock implementation backed by [`std::time::SystemTime`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
}

/// Filesystem abstraction for sender scanning and destination checks.
pub trait Fs: Send + Sync {
    /// Scans a sender file or directory tree safely (no symlinks/FIFOs).
    fn scan_path(&self, path: &Path) -> Result<Vec<ScannedFile>, CoreError>;

    /// Returns available writable bytes on the volume containing `dir`.
    fn available_space(&self, dir: &Path) -> Result<u64, CoreError>;

    /// Creates `dir` and any missing parent directories.
    fn create_dir_all(&self, dir: &Path) -> Result<(), CoreError>;

    /// Returns `true` if `path` exists.
    fn exists(&self, path: &Path) -> bool;
}

/// Real OS filesystem adapter. Scanning applies `.arcignore` and refuses `/` and `$HOME`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RealFs;

impl Fs for RealFs {
    fn scan_path(&self, path: &Path) -> Result<Vec<ScannedFile>, CoreError> {
        let options = ScanOptions {
            // A file that cannot be read fails the send instead of silently going missing.
            strict_permissions: true,
            ..ScanOptions::default()
        };
        Ok(scan_sender_path_with_opts(path, &options)?.files)
    }

    fn available_space(&self, dir: &Path) -> Result<u64, CoreError> {
        if let Ok(meta) = fs::metadata(dir)
            && is_dir_read_only(&meta)
        {
            return Err(CoreError::Safety(
                arc_safety::SafetyError::DestinationReadOnly {
                    path: dir.to_path_buf(),
                },
            ));
        }
        Ok(arc_safety::available_space(dir)?)
    }
    fn create_dir_all(&self, dir: &Path) -> Result<(), CoreError> {
        fs::create_dir_all(dir).map_err(arc_safety::SafetyError::from)?;
        Ok(())
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
}

/// Consumer of sanitized [`CoreEvent`] notifications emitted by the engine.
pub trait EventSink: Send + Sync {
    /// Emits a single lifecycle or progress event.
    fn emit(&self, event: CoreEvent);
}

/// Control-plane networking abstraction (implemented over `iroh` outside `arc-core`).
pub trait Transport: Send + Sync {
    /// Returns the local node's 32-byte endpoint identifier.
    fn endpoint_id(&self) -> EndpointId;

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
}
