//! Unix domain socket IPC backend (`0600` socket, `0700` dir, `peer_cred` UID verification).

use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

use crate::error::IpcError;
use crate::platform_ipc::{LocalIpcListener, LocalIpcStream};

/// Effective Unix user ID of this process.
#[allow(clippy::unnecessary_wraps)]
pub fn current_unix_uid() -> Result<u32, IpcError> {
    Ok(rustix::process::geteuid().as_raw())
}

pub(super) async fn bind_unix(endpoint: &Path) -> Result<LocalIpcListener, IpcError> {
    let expected_uid = current_unix_uid()?;

    if let Some(parent) = endpoint.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
        let parent_meta = fs::symlink_metadata(parent)?;
        if parent_meta.file_type().is_symlink() {
            return Err(IpcError::PermissionDenied(format!(
                "refusing symlink IPC parent directory {}",
                parent.display()
            )));
        }
        if parent_meta.uid() != expected_uid {
            return Err(IpcError::PermissionDenied(format!(
                "IPC directory {} owned by uid {} (expected {})",
                parent.display(),
                parent_meta.uid(),
                expected_uid
            )));
        }
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }

    match fs::symlink_metadata(endpoint) {
        Ok(meta) => {
            if meta.uid() != expected_uid {
                return Err(IpcError::PermissionDenied(format!(
                    "IPC socket {} owned by uid {} (expected {})",
                    endpoint.display(),
                    meta.uid(),
                    expected_uid
                )));
            }
            if !meta.file_type().is_socket() {
                return Err(IpcError::PermissionDenied(format!(
                    "existing path {} is not a Unix socket",
                    endpoint.display()
                )));
            }
            // Check whether a live daemon responds before removing a stale socket (`I01`).
            match tokio::time::timeout(
                Duration::from_millis(250),
                tokio::net::UnixStream::connect(endpoint),
            )
            .await
            {
                Ok(Ok(_live)) => {
                    return Err(IpcError::AlreadyRunning {
                        path: endpoint.to_path_buf(),
                    });
                }
                Ok(Err(e))
                    if matches!(
                        e.kind(),
                        io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                    ) =>
                {
                    fs::remove_file(endpoint)?;
                }
                Ok(Err(e)) => return Err(IpcError::Io(e)),
                Err(_timeout) => {
                    return Err(IpcError::AlreadyRunning {
                        path: endpoint.to_path_buf(),
                    });
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(IpcError::Io(e)),
    }

    let listener = tokio::net::UnixListener::bind(endpoint)?;
    fs::set_permissions(endpoint, fs::Permissions::from_mode(0o600))?;

    Ok(LocalIpcListener {
        endpoint: endpoint.to_path_buf(),
        inner: listener,
        expected_uid,
    })
}

pub(super) async fn connect_unix(endpoint: &Path) -> Result<LocalIpcStream, IpcError> {
    let stream = tokio::net::UnixStream::connect(endpoint).await?;
    let expected_uid = current_unix_uid()?;
    let cred = stream.peer_cred()?;
    if cred.uid() != expected_uid {
        return Err(IpcError::UnauthorizedPeer {
            peer_uid: cred.uid(),
            expected_uid,
        });
    }
    Ok(LocalIpcStream::Unix(stream))
}
