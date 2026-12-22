//! Cross-device atomic publish and copy-on-write reflink helpers (`C12`, `C22`, `D17`–`D18`).

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use super::fs_caps::map_disk_io_err;
use crate::error::SafetyError;
use crate::staging::{
    apply_safe_permissions, check_not_symlink, map_dir_err, parent_dir, unique_attempt_suffix,
};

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

fn unique_sibling_temp(dir: &Path, tag: &str) -> PathBuf {
    let suffix = unique_attempt_suffix();
    dir.join(format!(".arc-{tag}-{suffix}.tmp"))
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

// Only Unix can fail here; the signature stays the same on every platform.
#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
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
