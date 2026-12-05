//! Error types for `arc-safety`.

use std::io;
use std::path::PathBuf;
use thiserror::Error;

/// Errors returned by path validation, sender scanning, and atomic receiver writes.
#[derive(Debug, Error)]
pub enum SafetyError {
    /// Underlying filesystem I/O error.
    #[error("filesystem I/O error: {0}")]
    Io(#[from] io::Error),

    /// Path was empty, contained NUL, or had malformed components.
    #[error("invalid path: {0}")]
    InvalidPath(String),

    /// Path attempted traversal (`..`), absolute root, drive prefix, or UNC prefix.
    #[error("unsafe path rejected (traversal or rooted): {0}")]
    PathTraversal(String),

    /// Source path does not exist.
    #[error("path does not exist: {path}")]
    PathNotFound {
        /// Missing path.
        path: PathBuf,
    },

    /// Path or filename component exceeded configured length limits.
    #[error("path exceeds length limit ({len} > {max}): {path}")]
    PathTooLong {
        /// Offending path.
        path: PathBuf,
        /// Actual byte length.
        len: usize,
        /// Maximum allowed byte length.
        max: usize,
    },

    /// Sender scan found zero regular files (e.g. empty dir or only symlinks/special files).
    #[error("selection contains no regular files")]
    EmptySelection,

    /// Destination directory is read-only or not writable.
    #[error("destination directory is not writable: {path}")]
    DestinationReadOnly {
        /// Destination directory path.
        path: PathBuf,
    },

    /// Destination volume does not have enough free space.
    #[error("insufficient disk space: required {required} bytes, available {available} bytes")]
    InsufficientSpace {
        /// Bytes required for the file.
        required: u64,
        /// Bytes reported available on the destination volume.
        available: u64,
    },

    /// A symlink was planted at the destination or staging path.
    #[error("refusing to follow symlink at {path}")]
    SymlinkAtDestination {
        /// Path where the symlink was detected.
        path: PathBuf,
    },

    /// Written byte count did not match expected size.
    #[error("size mismatch: expected {expected} bytes, wrote {actual} bytes")]
    SizeMismatch {
        /// Expected byte count.
        expected: u64,
        /// Actual written byte count.
        actual: u64,
    },

    /// Computed BLAKE3 digest did not match expected hash.
    #[error("BLAKE3 hash mismatch")]
    HashMismatch {
        /// Expected BLAKE3 digest.
        expected: [u8; 32],
        /// Computed BLAKE3 digest.
        actual: [u8; 32],
    },

    /// Source file changed on disk during hashing or serving (`B11`, `B12`, `D13`).
    #[error("source file changed on disk: {path}")]
    SourceChanged {
        /// Path of the modified source file.
        path: PathBuf,
    },

    /// Source file was deleted or disappeared before completion (`B13`).
    #[error("source file was deleted: {path}")]
    SourceDeleted {
        /// Path of the deleted source file.
        path: PathBuf,
    },

    /// Sharing `/` or `$HOME` requires explicit confirmation (`B23`).
    #[error("sharing root or home directory requires explicit confirmation: {path}")]
    RootOrHomeConfirmationRequired {
        /// Offending root or home directory path.
        path: PathBuf,
    },

    /// Directory traversal exceeded configured maximum depth (`B21`).
    #[error("directory nesting depth {depth} exceeds maximum {max_depth}: {path}")]
    PathTooDeep {
        /// Deep path that exceeded the limit.
        path: PathBuf,
        /// Observed nesting depth.
        depth: usize,
        /// Configured maximum depth.
        max_depth: usize,
    },

    /// Sender file or directory was unreadable and strict permission mode is active (`B10`).
    #[error("permission denied reading source path: {path}")]
    PermissionDenied {
        /// Unreadable path.
        path: PathBuf,
    },

    /// Destination volume ran out of space or hit quota during transfer (`C09`, `C10`).
    #[error("destination disk full or quota exceeded; transfer paused")]
    DiskFullPaused,

    /// File exceeds the FAT32 4 GiB - 1 byte maximum file size (`C15`).
    #[error("file size {size} bytes exceeds FAT32 limit of {limit} bytes")]
    Fat32FileTooLarge {
        /// Requested file size in bytes.
        size: u64,
        /// Maximum supported file size on FAT32 (`4_294_967_295`).
        limit: u64,
    },

    /// Background disk write queue channel was closed unexpectedly.
    #[error("disk write queue is closed")]
    ChannelClosed,

    /// Internal worker thread or thread pool failure.
    #[error("worker pool error: {0}")]
    WorkerFailure(String),
}
