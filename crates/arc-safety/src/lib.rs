#![deny(unsafe_code)]
//! Security sanitizers for filesystem paths, atomic writes, and terminal escaping.

pub mod disk;
pub mod drift;
pub mod error;
pub mod hash_pool;
pub mod ignore;
pub mod path;
pub mod quarantine;
mod space;
pub mod terminal;
pub mod write_queue;

pub use disk::{
    FAT32_MAX_FILE_SIZE, ResumableReceiverFile, atomic_rename_or_copy, check_fat32_limit,
    copy_or_reflink, is_disk_full_error, preallocate_file, set_safe_mtime, validate_fat32_size,
};
pub use drift::{FileFingerprint, snapshot_file, verify_unchanged};
pub use error::SafetyError;
pub use hash_pool::HashPool;
pub use ignore::ArcIgnore;
pub use path::{
    AtomicReceiverFile, MAX_COMPONENT_BYTES, MAX_PATH_BYTES, ScanOptions, ScanReport, ScannedFile,
    SkippedEntry, resolve_collision, sanitize_component, sanitize_rel_path, scan_sender_path,
    scan_sender_path_with_opts,
};
pub use quarantine::{QuarantineOutcome, apply_quarantine, has_quarantine_marker};
pub use space::{available_space, is_dir_read_only};
pub use terminal::{sanitize_display, sanitize_json_text};
pub use write_queue::{DiskWriteQueue, WriteReceipt};
