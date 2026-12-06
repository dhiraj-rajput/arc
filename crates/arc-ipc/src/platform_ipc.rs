//! Cross-OS secure local IPC transport (Unix domain socket `0600` + UID `peer_cred`, Windows named pipe with current-user SID DACL). Never binds TCP.

use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::error::IpcError;

/// Resolves the local IPC endpoint using process environment variables,
/// matching `packages/arc-share/src/ipc-client.ts` `resolveIpcEndpoint`.
pub fn resolve_ipc_endpoint() -> Result<PathBuf, IpcError> {
    resolve_ipc_endpoint_with(|key| std::env::var(key).ok())
}

/// Resolves the local IPC endpoint using a custom environment lookup function (useful for tests).
pub fn resolve_ipc_endpoint_with(
    env_get: impl Fn(&str) -> Option<String>,
) -> Result<PathBuf, IpcError> {
    if let Some(explicit) = env_get("ARC_IPC_PATH") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }

    #[cfg(windows)]
    {
        let raw_user = env_get("USERNAME")
            .or_else(|| env_get("USER"))
            .unwrap_or_else(|| "default".to_owned());
        let safe_user: String = raw_user
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let final_user = if safe_user.is_empty() {
            "default"
        } else {
            safe_user.as_str()
        };
        Ok(PathBuf::from(format!(r"\\.\pipe\arc-arcd-{final_user}")))
    }

    #[cfg(unix)]
    {
        if let Some(xdg) = env_get("XDG_RUNTIME_DIR") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed).join("arc").join("arcd.sock"));
            }
        }

        let tmp_base = env_get("TMPDIR")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map_or_else(std::env::temp_dir, PathBuf::from);
        let uid = current_unix_uid()?;
        Ok(tmp_base.join(format!("arc-{uid}")).join("arcd.sock"))
    }
}

/// Cross-platform local IPC listener (`UnixListener` on Unix, `NamedPipeServer` on Windows).
#[derive(Debug)]
pub struct LocalIpcListener {
    endpoint: PathBuf,
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(unix)]
    expected_uid: u32,
    #[cfg(windows)]
    next_server: tokio::net::windows::named_pipe::NamedPipeServer,
}

impl LocalIpcListener {
    /// Binds a secure local-only IPC listener at `endpoint`.
    ///
    /// - Unix (`I01`, `I02`): creates `0700` parent directory, verifies ownership, cleans up stale
    ///   dead sockets, binds `UnixListener`, and sets socket mode `0600`.
    /// - Windows: creates a named pipe with `first_pipe_instance(true)` and a current-user SID DACL.
    // Only the Unix side awaits; callers use one API on every platform.
    #[cfg_attr(windows, allow(clippy::unused_async, clippy::unused_async_trait_impl))]
    pub async fn bind(endpoint: &Path) -> Result<Self, IpcError> {
        #[cfg(unix)]
        {
            bind_unix(endpoint).await
        }
        #[cfg(windows)]
        {
            bind_windows(endpoint)
        }
    }

    /// Returns the bound endpoint path or pipe name.
    #[must_use]
    pub fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    /// Accepts the next authenticated local client connection.
    ///
    /// On Unix, verifies `stream.peer_cred()?.uid() == expected_uid` (`I02`).
    pub async fn accept(&mut self) -> Result<LocalIpcStream, IpcError> {
        #[cfg(unix)]
        {
            let (stream, _addr) = self.inner.accept().await?;
            let cred = stream.peer_cred()?;
            if cred.uid() != self.expected_uid {
                return Err(IpcError::UnauthorizedPeer {
                    peer_uid: cred.uid(),
                    expected_uid: self.expected_uid,
                });
            }
            Ok(LocalIpcStream::Unix(stream))
        }
        #[cfg(windows)]
        {
            self.next_server.connect().await?;
            let replacement = win_acl::create_pipe_server(&self.endpoint, false)?;
            let connected = std::mem::replace(&mut self.next_server, replacement);
            Ok(LocalIpcStream::WindowsServer(connected))
        }
    }
}

/// Cross-platform connected local IPC stream implementing [`AsyncRead`] + [`AsyncWrite`].
#[derive(Debug)]
pub enum LocalIpcStream {
    /// Unix domain socket stream.
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    /// Connected Windows named pipe server instance.
    #[cfg(windows)]
    WindowsServer(tokio::net::windows::named_pipe::NamedPipeServer),
    /// Connected Windows named pipe client instance.
    #[cfg(windows)]
    WindowsClient(tokio::net::windows::named_pipe::NamedPipeClient),
}

impl LocalIpcStream {
    /// Connects as a local client to an active daemon listener at `endpoint`.
    // Only the Unix side awaits; callers use one API on every platform.
    #[cfg_attr(windows, allow(clippy::unused_async, clippy::unused_async_trait_impl))]
    pub async fn connect(endpoint: &Path) -> Result<Self, IpcError> {
        #[cfg(unix)]
        {
            let stream = tokio::net::UnixStream::connect(endpoint).await?;
            let expected_uid = current_unix_uid()?;
            let cred = stream.peer_cred()?;
            if cred.uid() != expected_uid {
                return Err(IpcError::UnauthorizedPeer {
                    peer_uid: cred.uid(),
                    expected_uid,
                });
            }
            Ok(Self::Unix(stream))
        }
        #[cfg(windows)]
        {
            let client = tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint)?;
            Ok(Self::WindowsClient(client))
        }
    }
}

impl AsyncRead for LocalIpcStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_read(cx, buf),
            #[cfg(windows)]
            Self::WindowsServer(server) => Pin::new(server).poll_read(cx, buf),
            #[cfg(windows)]
            Self::WindowsClient(client) => Pin::new(client).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for LocalIpcStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_write(cx, data),
            #[cfg(windows)]
            Self::WindowsServer(server) => Pin::new(server).poll_write(cx, data),
            #[cfg(windows)]
            Self::WindowsClient(client) => Pin::new(client).poll_write(cx, data),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_flush(cx),
            #[cfg(windows)]
            Self::WindowsServer(server) => Pin::new(server).poll_flush(cx),
            #[cfg(windows)]
            Self::WindowsClient(client) => Pin::new(client).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_shutdown(cx),
            #[cfg(windows)]
            Self::WindowsServer(server) => Pin::new(server).poll_shutdown(cx),
            #[cfg(windows)]
            Self::WindowsClient(client) => Pin::new(client).poll_shutdown(cx),
        }
    }
}

/// Effective Unix user ID of this process.
#[cfg(unix)]
pub fn current_unix_uid() -> Result<u32, IpcError> {
    use std::os::unix::fs::MetadataExt;

    if let Ok(meta) = std::fs::metadata("/proc/self") {
        return Ok(meta.uid());
    }

    let pid = std::process::id();
    let probe = std::env::temp_dir().join(format!(".arc-uid-probe-{pid}"));
    let _ = std::fs::remove_file(&probe);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)?;
    let uid = file.metadata()?.uid();
    drop(file);
    let _ = std::fs::remove_file(&probe);
    Ok(uid)
}

#[cfg(unix)]
async fn bind_unix(endpoint: &Path) -> Result<LocalIpcListener, IpcError> {
    use std::fs;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use std::time::Duration;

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

#[cfg(windows)]
fn bind_windows(endpoint: &Path) -> Result<LocalIpcListener, IpcError> {
    let server = win_acl::create_pipe_server(endpoint, true)?;
    Ok(LocalIpcListener {
        endpoint: endpoint.to_path_buf(),
        next_server: server,
    })
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win_acl {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INSUFFICIENT_BUFFER, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
        HLOCAL, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, SET_ACCESS, SetEntriesInAclW, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{
        ACL, GetTokenInformation, InitializeSecurityDescriptor, NO_INHERITANCE,
        SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SetSecurityDescriptorDacl, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    use crate::error::IpcError;

    const SECURITY_DESCRIPTOR_REVISION_V1: u32 = 1;

    struct HandleGuard(HANDLE);

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an open Win32 token handle owned exclusively by this guard.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    struct LocalMemGuard(*mut ACL);

    impl Drop for LocalMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `SetEntriesInAclW` and must be freed via `LocalFree`.
                unsafe {
                    LocalFree(self.0.cast::<c_void>() as HLOCAL);
                }
            }
        }
    }

    pub(super) fn create_pipe_server(
        endpoint: &Path,
        first_instance: bool,
    ) -> Result<NamedPipeServer, IpcError> {
        let mut token_handle: HANDLE = null_mut();
        // SAFETY: `GetCurrentProcess()` returns a pseudo-handle; `token_handle` receives the opened token.
        let ok =
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token_handle) };
        if ok == 0 {
            // SAFETY: Reads thread-local Win32 error code immediately after failed Win32 call.
            let code = unsafe { GetLastError() };
            return Err(IpcError::WindowsAcl(format!(
                "OpenProcessToken failed with Win32 error {code}"
            )));
        }
        let _token_guard = HandleGuard(token_handle);

        let mut needed: u32 = 0;
        // SAFETY: Querying required buffer length by passing null buffer and size 0.
        let _ =
            unsafe { GetTokenInformation(token_handle, TokenUser, null_mut(), 0, &raw mut needed) };
        // SAFETY: Reads Win32 error code immediately after `GetTokenInformation`.
        let err_code = unsafe { GetLastError() };
        if err_code != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
            return Err(IpcError::WindowsAcl(format!(
                "GetTokenInformation(size) failed with Win32 error {err_code}"
            )));
        }

        // `u64` storage keeps the buffer aligned for `TOKEN_USER`.
        let mut token_buf = vec![0u64; usize::try_from(needed).unwrap_or(usize::MAX).div_ceil(8)];
        // SAFETY: `token_buf` has at least `needed` writable bytes as returned by the prior size query.
        let ok = unsafe {
            GetTokenInformation(
                token_handle,
                TokenUser,
                token_buf.as_mut_ptr().cast::<c_void>(),
                needed,
                &raw mut needed,
            )
        };
        if ok == 0 {
            // SAFETY: Reads Win32 error code immediately after failed `GetTokenInformation`.
            let code = unsafe { GetLastError() };
            return Err(IpcError::WindowsAcl(format!(
                "GetTokenInformation(TokenUser) failed with Win32 error {code}"
            )));
        }

        // SAFETY: `token_buf` was populated with a valid `TOKEN_USER` structure by `GetTokenInformation`.
        let user_sid = unsafe {
            let token_user = &*(token_buf.as_ptr().cast::<TOKEN_USER>());
            token_user.User.Sid
        };
        if user_sid.is_null() {
            return Err(IpcError::WindowsAcl(
                "current process token has null user SID".to_owned(),
            ));
        }

        let ea = EXPLICIT_ACCESS_W {
            grfAccessPermissions: GENERIC_READ | GENERIC_WRITE,
            grfAccessMode: SET_ACCESS,
            grfInheritance: NO_INHERITANCE,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: null_mut(),
                MultipleTrusteeOperation: 0,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_USER,
                ptstrName: user_sid.cast::<u16>(),
            },
        };

        let mut pacl: *mut ACL = null_mut();
        // SAFETY: `ea` points to a valid `EXPLICIT_ACCESS_W` referencing `user_sid` in `token_buf`.
        let acl_status = unsafe { SetEntriesInAclW(1, &raw const ea, null(), &raw mut pacl) };
        if acl_status != 0 || pacl.is_null() {
            return Err(IpcError::WindowsAcl(format!(
                "SetEntriesInAclW failed with Win32 error {acl_status}"
            )));
        }
        let _acl_guard = LocalMemGuard(pacl);

        // SAFETY: `SECURITY_DESCRIPTOR` is immediately initialized by `InitializeSecurityDescriptor`.
        let mut sd: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
        // SAFETY: `sd` points to aligned writable memory for a `SECURITY_DESCRIPTOR`.
        if unsafe {
            InitializeSecurityDescriptor((&raw mut sd).cast(), SECURITY_DESCRIPTOR_REVISION_V1)
        } == 0
        {
            // SAFETY: Reads Win32 error code immediately after failed Win32 call.
            let code = unsafe { GetLastError() };
            return Err(IpcError::WindowsAcl(format!(
                "InitializeSecurityDescriptor failed with Win32 error {code}"
            )));
        }

        // SAFETY: Both `sd` and `pacl` are valid initialized Win32 security structures.
        if unsafe { SetSecurityDescriptorDacl((&raw mut sd).cast(), 1, pacl, 0) } == 0 {
            // SAFETY: Reads Win32 error code immediately after failed Win32 call.
            let code = unsafe { GetLastError() };
            return Err(IpcError::WindowsAcl(format!(
                "SetSecurityDescriptorDacl failed with Win32 error {code}"
            )));
        }

        let mut sa = SECURITY_ATTRIBUTES {
            nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
            lpSecurityDescriptor: (&raw mut sd).cast::<c_void>(),
            bInheritHandle: 0,
        };

        let mut opts = ServerOptions::new();
        opts.first_pipe_instance(first_instance)
            .access_inbound(true)
            .access_outbound(true);

        // SAFETY: `sa` points to valid `SECURITY_ATTRIBUTES` + `SECURITY_DESCRIPTOR` + `ACL` for the duration of the synchronous CreateNamedPipeW call.
        let server = unsafe {
            opts.create_with_security_attributes_raw(
                endpoint.as_os_str(),
                (&raw mut sa).cast::<c_void>(),
            )
        }?;
        Ok(server)
    }
}
