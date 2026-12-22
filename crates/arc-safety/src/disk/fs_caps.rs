//! Filesystem capabilities: disk-full error classification, preallocation, and FAT32 limits.

use std::fs::File;
use std::io;
use std::path::Path;

use crate::error::SafetyError;

/// Maximum file size supported by FAT32 volumes (`4 GiB - 1` byte, `C15`).
pub const FAT32_MAX_FILE_SIZE: u64 = 0xFFFF_FFFF;

/// Returns `true` when `err` indicates out-of-space (`ENOSPC`) or quota exceeded (`EDQUOT`).
#[must_use]
pub fn is_disk_full_error(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::StorageFull || is_platform_space_error(err)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn is_platform_space_error(err: &io::Error) -> bool {
    matches!(
        rustix::io::Errno::from_io_error(err),
        Some(rustix::io::Errno::NOSPC | rustix::io::Errno::DQUOT)
    )
}

#[cfg(windows)]
fn is_platform_space_error(err: &io::Error) -> bool {
    // ERROR_HANDLE_DISK_FULL (39), ERROR_DISK_FULL (112), ERROR_DISK_QUOTA_EXCEEDED (1295).
    matches!(err.raw_os_error(), Some(39 | 112 | 1295))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
const fn is_platform_space_error(_err: &io::Error) -> bool {
    false
}

pub(crate) fn map_disk_io_err(err: io::Error) -> SafetyError {
    if is_disk_full_error(&err) {
        SafetyError::DiskFullPaused
    } else {
        SafetyError::Io(err)
    }
}

/// Preallocates disk blocks for `file` up to `size` bytes (`C08`–`C10`).
///
/// On Linux, uses `fallocate(0, size)` and falls back to `File::set_len(size)` when the
/// underlying filesystem returns `EOPNOTSUPP` or `ENOSYS`. Maps `ENOSPC`/`EDQUOT` to
/// [`SafetyError::DiskFullPaused`].
pub fn preallocate_file(file: &File, size: u64) -> Result<(), SafetyError> {
    if size == 0 {
        return file.set_len(0).map_err(map_disk_io_err);
    }

    #[cfg(target_os = "linux")]
    {
        match rustix::fs::fallocate(file, rustix::fs::FallocateFlags::empty(), 0, size) {
            Ok(()) => return Ok(()),
            Err(err) if err == rustix::io::Errno::OPNOTSUPP || err == rustix::io::Errno::NOSYS => {}
            Err(err) if err == rustix::io::Errno::NOSPC || err == rustix::io::Errno::DQUOT => {
                return Err(SafetyError::DiskFullPaused);
            }
            Err(err) => return Err(map_disk_io_err(io::Error::from(err))),
        }
    }

    file.set_len(size).map_err(map_disk_io_err)
}

/// Validates `file_size` against the FAT32 4 GiB limit when `dest_dir` resides on FAT32 (`C15`).
pub fn check_fat32_limit(dest_dir: &Path, file_size: u64) -> Result<(), SafetyError> {
    validate_fat32_size(is_fat32_filesystem(dest_dir), file_size)
}

/// Validates `file_size` against [`FAT32_MAX_FILE_SIZE`] when `is_fat32` is `true` (`C15`).
pub const fn validate_fat32_size(is_fat32: bool, file_size: u64) -> Result<(), SafetyError> {
    if is_fat32 && file_size > FAT32_MAX_FILE_SIZE {
        return Err(SafetyError::Fat32FileTooLarge {
            size: file_size,
            limit: FAT32_MAX_FILE_SIZE,
        });
    }
    Ok(())
}

fn is_fat32_filesystem(dest_dir: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        const MSDOS_SUPER_MAGIC: i64 = 0x4d44;
        if let Ok(stat) = rustix::fs::statfs(dest_dir) {
            return stat.f_type == MSDOS_SUPER_MAGIC;
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = dest_dir;
        false
    }
}
