//! Resumable disk I/O, preallocation, cross-device atomic publish,
//! FAT32 checks, and copy/reflink helpers (`C08`–`C12`, `C15`, `D04`–`D05`, `D17`–`D18`).

mod fs_caps;
mod offset_io;
mod publish;
mod resumable;

pub use fs_caps::{
    FAT32_MAX_FILE_SIZE, check_fat32_limit, is_disk_full_error, preallocate_file,
    validate_fat32_size,
};
pub use publish::{atomic_rename_or_copy, copy_or_reflink};
pub use resumable::ResumableReceiverFile;
