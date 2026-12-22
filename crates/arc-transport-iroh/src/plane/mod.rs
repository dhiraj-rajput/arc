//! `iroh-blobs` data plane: staging on the sender, capped download and safe publishing on
//! the receiver (`D05`, `D17`, `D18`).

use std::fs;
use std::path::PathBuf;

mod download;
mod export;
mod fetch;
mod paths;
mod publish;
mod send;
mod staging;

pub(crate) use fetch::{
    FetchContext, fetch_by_ticket_blobs, fetch_collection_manifest_blobs, fetch_offer_blobs,
};
pub use send::MAX_CONCURRENT_SMALL_IMPORTS;
pub(crate) use send::{delete_tags_for_hash, send_file_blobs};

/// Removes a staging file when it goes out of scope.
struct TempFileCleanup(PathBuf);

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
