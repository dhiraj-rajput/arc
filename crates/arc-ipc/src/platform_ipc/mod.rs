//! Cross-OS secure local IPC transport (Unix domain socket `0600` + UID `peer_cred`,
//! Windows named pipe with current-user SID DACL). Never binds TCP.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::error::IpcError;

#[cfg(unix)]
pub use unix::current_unix_uid;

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
    pub(super) endpoint: PathBuf,
    #[cfg(unix)]
    pub(super) inner: tokio::net::UnixListener,
    #[cfg(unix)]
    pub(super) expected_uid: u32,
    #[cfg(windows)]
    pub(super) next_server: tokio::net::windows::named_pipe::NamedPipeServer,
}

impl LocalIpcListener {
    /// Binds a secure local-only IPC listener at `endpoint`.
    ///
    /// - Unix (`I01`, `I02`): creates `0700` parent directory, verifies ownership, cleans up stale
    ///   dead sockets, binds `UnixListener`, and sets socket mode `0600`.
    /// - Windows: creates a named pipe with `first_pipe_instance(true)`, `reject_remote_clients(true)`,
    ///   and a current-user SID DACL.
    pub async fn bind(endpoint: &Path) -> Result<Self, IpcError> {
        #[cfg(unix)]
        {
            unix::bind_unix(endpoint).await
        }
        #[cfg(windows)]
        {
            tokio::task::yield_now().await;
            windows::bind_windows(endpoint)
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
            loop {
                let (stream, _addr) = self.inner.accept().await?;
                let cred = match stream.peer_cred() {
                    Ok(cred) => cred,
                    // On macOS/BSD, `getpeereid` returns `ENOTCONN`/`ECONNRESET` if a short-lived
                    // peer (e.g., `bind()` liveness probe) disconnects before `accept()` runs.
                    Err(err)
                        if matches!(
                            err.kind(),
                            io::ErrorKind::NotConnected | io::ErrorKind::ConnectionReset
                        ) =>
                    {
                        continue;
                    }
                    Err(err) => return Err(IpcError::Io(err)),
                };
                if cred.uid() != self.expected_uid {
                    return Err(IpcError::UnauthorizedPeer {
                        peer_uid: cred.uid(),
                        expected_uid: self.expected_uid,
                    });
                }
                return Ok(LocalIpcStream::Unix(stream));
            }
        }
        #[cfg(windows)]
        {
            self.next_server.connect().await?;
            let replacement = windows::create_pipe_server(&self.endpoint, false)?;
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
    pub async fn connect(endpoint: &Path) -> Result<Self, IpcError> {
        #[cfg(unix)]
        {
            unix::connect_unix(endpoint).await
        }
        #[cfg(windows)]
        {
            windows::connect_windows(endpoint).await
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
