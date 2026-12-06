//! `iroh-blobs` data-plane helpers implementing `Send`, `Get`, `ExportMode::Copy`,
//! bounded concurrent imports, drift/hash caching, local dedup (`D17`–`D18`),
//! resumable corruption recovery (`D05`), path sanitization, and `AtomicReceiverFile`.

use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use arc_core::{EndpointId, FetchResult, PreparedShare};
use arc_proto::{OfferSummary, Ticket};
use arc_safety::{
    AtomicReceiverFile, MAX_COMPONENT_BYTES, ResumableReceiverFile, SafetyError, ScannedFile,
    copy_or_reflink, resolve_collision, sanitize_component, sanitize_display, sanitize_rel_path,
    snapshot_file, verify_unchanged,
};
use arc_storage::{ArcStore, HashCacheEntry, HistoryStatus};
use iroh::Endpoint;
use iroh_blobs::{
    BlobFormat, Hash, HashAndFormat,
    api::{
        Store,
        blobs::{AddPathOptions, ExportOptions},
        downloader::{Downloader, Shuffled},
        proto::{ExportMode, ImportMode},
    },
    format::collection::Collection,
    store::fs::FsStore,
};
use n0_future::{FuturesUnordered, StreamExt};
use tokio::sync::Semaphore;
use tracing::{debug, warn};

use crate::error::TransportError;
use crate::path_telemetry::{TelemetryCache, path_telemetry, record_endpoint_telemetry};

/// Maximum concurrent file imports when staging multi-file selections (`arc-bench` / ADR 0005).
pub const MAX_CONCURRENT_SMALL_IMPORTS: usize = 32;

struct TempFileCleanup(PathBuf);

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

mod export;
mod fetch;
mod paths;
mod send;

pub(crate) use fetch::{FetchContext, fetch_by_ticket_blobs, fetch_offer_blobs};
pub(crate) use send::send_file_blobs;
