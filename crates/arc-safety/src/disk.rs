//! Resumable disk I/O, preallocation, cross-device atomic publish, mtime clamping,
//! FAT32 checks, and copy/reflink helpers (`C08`–`C12`, `C15`, `C21`, `D04`–`D05`, `D17`–`D18`).

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use crate::error::SafetyError;
use crate::path::{apply_safe_permissions, map_dir_err};

/// Maximum file size supported by FAT32 volumes (`4 GiB - 1` byte, `C15`).
pub const FAT32_MAX_FILE_SIZE: u64 = 0xFFFF_FFFF;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Returns `true` when `err` indicates out-of-space (`ENOSPC`) or quota exceeded (`EDQUOT`).
#[must_use]
pub fn is_disk_full_error(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::StorageFull {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        if matches!(
            rustix::io::Errno::from_io_error(err),
            Some(rustix::io::Errno::NOSPC | rustix::io::Errno::DQUOT)
        ) {
            return true;
        }
    }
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

/// Sets the modified timestamp of `path` clamped to `<= now_unix` (`C21`).
pub fn set_safe_mtime(path: &Path, mtime_unix: i64, now_unix: i64) -> Result<(), SafetyError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(SafetyError::SymlinkAtDestination {
            path: path.to_path_buf(),
        });
    }

    let clamped = mtime_unix.min(now_unix);
    let target_time = if clamped >= 0 {
        UNIX_EPOCH
            .checked_add(Duration::from_secs(clamped.cast_unsigned()))
            .unwrap_or(UNIX_EPOCH)
    } else {
        UNIX_EPOCH
            .checked_sub(Duration::from_secs(clamped.unsigned_abs()))
            .unwrap_or(UNIX_EPOCH)
    };

    let file = OpenOptions::new().write(true).open(path)?;
    file.set_modified(target_time)?;
    Ok(())
}

/// Atomically moves `src` to `dst`, falling back to `copy + fsync + rename` on `EXDEV` (`C12`).
pub fn atomic_rename_or_copy(src: &Path, dst: &Path) -> Result<(), SafetyError> {
    check_not_symlink(src)?;
    check_not_symlink(dst)?;

    match fs::rename(src, dst) {
        Ok(()) => {
            sync_parent_dir(dst)?;
            Ok(())
        }
        Err(err) if is_cross_device_error(&err) => cross_device_publish(src, dst),
        Err(err) => Err(map_disk_io_err(err)),
    }
}

/// Copies `src` to `dst` using OS copy-on-write reflink when supported, falling back to
/// standard copy, stripping executable bits and publishing atomically (`D17`–`D18`, `C22`).
pub fn copy_or_reflink(src: &Path, dst: &Path) -> Result<(), SafetyError> {
    check_not_symlink(src)?;
    check_not_symlink(dst)?;

    match fs::symlink_metadata(src) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            return Err(SafetyError::InvalidPath(format!(
                "source is not a regular file: {}",
                src.display()
            )));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SafetyError::PathNotFound {
                path: src.to_path_buf(),
            });
        }
        Err(err) => return Err(SafetyError::Io(err)),
    }

    let dst_dir = parent_dir(dst);
    let tmp_dst = unique_sibling_temp(dst_dir, "reflink");

    let copy_res = reflink_copy::reflink_or_copy(src, &tmp_dst);
    if let Err(err) = copy_res {
        let _ = fs::remove_file(&tmp_dst);
        return Err(map_disk_io_err(err));
    }

    if let Err(err) = finalize_staged_file(&tmp_dst, dst) {
        let _ = fs::remove_file(&tmp_dst);
        return Err(err);
    }

    Ok(())
}

/// Crash-safe, out-of-order, hash-verified resumable receiver file backed by `.arc-tmp/<hex>.partial`.
///
/// Unlike [`crate::AtomicReceiverFile`], dropping an uncommitted [`ResumableReceiverFile`]
/// preserves the `.partial` file on disk so interrupted transfers can resume (`C09`–`C11`, `D04`–`D05`).
#[derive(Debug)]
pub struct ResumableReceiverFile {
    temp_path: PathBuf,
    final_path: PathBuf,
    file: File,
    expected_hash: [u8; 32],
    expected_size: u64,
}

impl ResumableReceiverFile {
    /// Opens an existing `.arc-tmp/<hex>.partial` file to resume, or creates and preallocates
    /// a new one on the same volume as `dest_path` (`C08`–`C11`, `C15`, `C18`).
    ///
    /// Unrelated `.partial` files in `.arc-tmp` are left untouched (`C11`).
    pub fn open_or_create(
        dest_path: &Path,
        expected_size: u64,
        expected_hash: [u8; 32],
        space_check: impl FnOnce(&Path) -> Result<u64, SafetyError>,
    ) -> Result<Self, SafetyError> {
        if dest_path.as_os_str().is_empty() {
            return Err(SafetyError::InvalidPath(
                "destination path is empty".to_owned(),
            ));
        }

        let dest_dir = parent_dir(dest_path);
        let dir_meta = fs::symlink_metadata(dest_dir).map_err(|e| map_dir_err(e, dest_dir))?;
        if !dir_meta.is_dir() {
            return Err(SafetyError::InvalidPath(format!(
                "destination parent is not a directory: {}",
                dest_dir.display()
            )));
        }
        if crate::space::is_dir_read_only(&dir_meta) {
            return Err(SafetyError::DestinationReadOnly {
                path: dest_dir.to_path_buf(),
            });
        }

        check_fat32_limit(dest_dir, expected_size)?;

        let available = space_check(dest_dir)?;
        if available < expected_size {
            return Err(SafetyError::InsufficientSpace {
                required: expected_size,
                available,
            });
        }

        check_not_symlink(dest_path)?;
        let tmp_dir = ensure_arc_tmp_dir(dest_dir)?;
        let hex = blake3::Hash::from(expected_hash).to_hex();
        let temp_path = tmp_dir.join(format!("{hex}.partial"));

        let file = match fs::symlink_metadata(&temp_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(SafetyError::SymlinkAtDestination { path: temp_path });
                }
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&temp_path)
                    .map_err(|e| map_dir_err(e, dest_dir))?;
                if meta.len() < expected_size {
                    preallocate_file(&file, expected_size)?;
                } else if meta.len() > expected_size {
                    file.set_len(expected_size).map_err(map_disk_io_err)?;
                }
                file
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&temp_path)
                    .map_err(|e| map_dir_err(e, dest_dir))?;
                apply_safe_permissions(&file)?;
                preallocate_file(&file, expected_size)?;
                file
            }
            Err(err) => return Err(map_dir_err(err, dest_dir)),
        };

        Ok(Self {
            temp_path,
            final_path: dest_path.to_path_buf(),
            file,
            expected_hash,
            expected_size,
        })
    }

    /// Returns the `.partial` staging file path.
    #[must_use]
    pub fn temp_path(&self) -> &Path {
        &self.temp_path
    }

    /// Returns the intended final destination path.
    #[must_use]
    pub fn final_path(&self) -> &Path {
        &self.final_path
    }

    /// Returns the expected final byte size.
    #[must_use]
    pub const fn expected_size(&self) -> u64 {
        self.expected_size
    }

    /// Returns the expected whole-file BLAKE3 digest.
    #[must_use]
    pub const fn expected_hash(&self) -> &[u8; 32] {
        &self.expected_hash
    }

    /// Verifies `data` against `expected_chunk_hash` and writes it at `offset` (`D04`, `D05`).
    pub fn write_verified_chunk(
        &self,
        offset: u64,
        data: &[u8],
        expected_chunk_hash: &[u8; 32],
    ) -> Result<(), SafetyError> {
        let len_u64 = u64::try_from(data.len())
            .map_err(|_| SafetyError::InvalidPath("chunk size exceeds u64".to_owned()))?;
        let end = offset
            .checked_add(len_u64)
            .ok_or(SafetyError::SizeMismatch {
                expected: self.expected_size,
                actual: u64::MAX,
            })?;
        if end > self.expected_size {
            return Err(SafetyError::SizeMismatch {
                expected: self.expected_size,
                actual: end,
            });
        }

        let actual_hash = *blake3::hash(data).as_bytes();
        if actual_hash != *expected_chunk_hash {
            return Err(SafetyError::HashMismatch {
                expected: *expected_chunk_hash,
                actual: actual_hash,
            });
        }

        write_all_at_offset(&self.file, data, offset).map_err(map_disk_io_err)
    }

    /// Reads an existing chunk at `offset..offset+len` and returns `true` iff its BLAKE3 digest
    /// matches `expected_chunk_hash` (`D05`).
    pub fn verify_existing_chunk(
        &self,
        offset: u64,
        len: usize,
        expected_chunk_hash: &[u8; 32],
    ) -> Result<bool, SafetyError> {
        let Ok(len_u64) = u64::try_from(len) else {
            return Ok(false);
        };
        let Some(end) = offset.checked_add(len_u64) else {
            return Ok(false);
        };
        if end > self.expected_size {
            return Ok(false);
        }

        let file_len = self.file.metadata()?.len();
        if end > file_len {
            return Ok(false);
        }

        let mut buf = vec![0u8; len];
        if !read_exact_at_offset(&self.file, &mut buf, offset)? {
            return Ok(false);
        }
        let actual = *blake3::hash(&buf).as_bytes();
        Ok(actual == *expected_chunk_hash)
    }

    /// Flushes file contents and metadata to stable storage without committing.
    pub fn sync_all(&self) -> Result<(), SafetyError> {
        self.file.sync_all().map_err(map_disk_io_err)
    }

    /// Verifies the full partial file's size and BLAKE3 digest, syncs file and parent directory,
    /// strips executable bits, and atomically publishes to `final_path` (`C12`, `C18`, `C22`).
    pub fn commit(self) -> Result<PathBuf, SafetyError> {
        let actual_len = self.file.metadata()?.len();
        if actual_len != self.expected_size {
            return Err(SafetyError::SizeMismatch {
                expected: self.expected_size,
                actual: actual_len,
            });
        }

        let actual_hash = hash_file_at_offsets(&self.file, self.expected_size)?;
        if actual_hash != self.expected_hash {
            return Err(SafetyError::HashMismatch {
                expected: self.expected_hash,
                actual: actual_hash,
            });
        }

        apply_safe_permissions(&self.file)?;
        self.file.sync_all().map_err(map_disk_io_err)?;
        drop(self.file);

        check_not_symlink(&self.final_path)?;
        let temp_meta = fs::symlink_metadata(&self.temp_path)?;
        if temp_meta.file_type().is_symlink() || !temp_meta.is_file() {
            return Err(SafetyError::SymlinkAtDestination {
                path: self.temp_path,
            });
        }

        atomic_rename_or_copy(&self.temp_path, &self.final_path)?;
        Ok(self.final_path)
    }

    /// Discards the staging `.partial` file explicitly.
    pub fn abort(self) -> Result<(), SafetyError> {
        drop(self.file);
        match fs::remove_file(&self.temp_path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(SafetyError::Io(err)),
        }
    }
}

fn ensure_arc_tmp_dir(dest_dir: &Path) -> Result<PathBuf, SafetyError> {
    let tmp_dir = dest_dir.join(".arc-tmp");
    match fs::symlink_metadata(&tmp_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(SafetyError::SymlinkAtDestination { path: tmp_dir });
            }
            if !meta.is_dir() {
                return Err(SafetyError::InvalidPath(format!(
                    ".arc-tmp exists and is not a directory: {}",
                    tmp_dir.display()
                )));
            }
            if crate::space::is_dir_read_only(&meta) {
                return Err(SafetyError::DestinationReadOnly { path: tmp_dir });
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(&tmp_dir).map_err(|e| map_dir_err(e, dest_dir))?;
        }
        Err(err) => return Err(map_dir_err(err, dest_dir)),
    }
    Ok(tmp_dir)
}

fn check_not_symlink(path: &Path) -> Result<(), SafetyError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(SafetyError::SymlinkAtDestination {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

fn unique_sibling_temp(dir: &Path, tag: &str) -> PathBuf {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    dir.join(format!(".arc-{tag}-{pid}-{seq}.tmp"))
}

fn is_cross_device_error(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(unix)]
    {
        // EXDEV = 18 on Linux/macOS/BSD when std hasn't mapped it.
        if err.raw_os_error() == Some(18) {
            return true;
        }
    }
    false
}

fn cross_device_publish(src: &Path, dst: &Path) -> Result<(), SafetyError> {
    let dst_dir = parent_dir(dst);
    let tmp_dst = unique_sibling_temp(dst_dir, "exdev");

    let mut src_file = File::open(src)?;
    let mut tmp_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_dst)
        .map_err(|e| map_dir_err(e, dst_dir))?;

    if let Err(err) = io::copy(&mut src_file, &mut tmp_file) {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_dst);
        return Err(map_disk_io_err(err));
    }
    drop(tmp_file);

    if let Err(err) = finalize_staged_file(&tmp_dst, dst) {
        let _ = fs::remove_file(&tmp_dst);
        return Err(err);
    }

    let _ = fs::remove_file(src);
    Ok(())
}

fn finalize_staged_file(tmp_dst: &Path, dst: &Path) -> Result<(), SafetyError> {
    let file = OpenOptions::new().read(true).write(true).open(tmp_dst)?;
    apply_safe_permissions(&file)?;
    file.sync_all().map_err(map_disk_io_err)?;
    drop(file);

    check_not_symlink(dst)?;
    fs::rename(tmp_dst, dst).map_err(map_disk_io_err)?;
    sync_parent_dir(dst)?;
    Ok(())
}

fn sync_parent_dir(path: &Path) -> Result<(), SafetyError> {
    #[cfg(unix)]
    {
        let dir = parent_dir(path);
        let dir_file = File::open(dir)?;
        dir_file.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn hash_file_at_offsets(file: &File, expected_size: u64) -> Result<[u8; 32], SafetyError> {
    const BUF_LEN: usize = 65_536;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; BUF_LEN];
    let mut offset = 0u64;

    while offset < expected_size {
        let remaining = expected_size.saturating_sub(offset);
        let to_read = usize::try_from(remaining).unwrap_or(BUF_LEN).min(BUF_LEN);
        let slice = buf
            .get_mut(..to_read)
            .ok_or_else(|| SafetyError::InvalidPath("read buffer slice error".to_owned()))?;
        if !read_exact_at_offset(file, slice, offset)? {
            return Err(SafetyError::SizeMismatch {
                expected: expected_size,
                actual: offset,
            });
        }
        hasher.update(slice);
        let read_u64 = u64::try_from(to_read).unwrap_or(u64::MAX);
        offset = offset.saturating_add(read_u64);
    }

    Ok(*hasher.finalize().as_bytes())
}

fn write_all_at_offset(file: &File, data: &[u8], offset: u64) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.write_all_at(data, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut written_total = 0usize;
        while written_total < data.len() {
            let cur_off = offset.saturating_add(u64::try_from(written_total).unwrap_or(u64::MAX));
            let slice = data.get(written_total..).unwrap_or(&[]);
            let n = file.seek_write(slice, cur_off)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write chunk bytes",
                ));
            }
            written_total = written_total.saturating_add(n);
        }
        Ok(())
    }
}

fn read_exact_at_offset(file: &File, buf: &mut [u8], offset: u64) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        match file.read_exact_at(buf, offset) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
            Err(err) => Err(err),
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut read_total = 0usize;
        while read_total < buf.len() {
            let cur_off = offset.saturating_add(u64::try_from(read_total).unwrap_or(u64::MAX));
            let slice = buf.get_mut(read_total..).unwrap_or(&mut []);
            let n = file.seek_read(slice, cur_off)?;
            if n == 0 {
                return Ok(false);
            }
            read_total = read_total.saturating_add(n);
        }
        Ok(true)
    }
}
