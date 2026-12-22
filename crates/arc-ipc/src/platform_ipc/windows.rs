//! Windows named pipe IPC backend with current-user SID DACL and remote-client rejection.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::Duration;

use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    HLOCAL, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, SET_ACCESS, SetEntriesInAclW, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACL, GetTokenInformation, InitializeSecurityDescriptor, NO_INHERITANCE, SECURITY_ATTRIBUTES,
    SECURITY_DESCRIPTOR, SetSecurityDescriptorDacl, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::error::IpcError;
use crate::platform_ipc::{LocalIpcListener, LocalIpcStream};

const SECURITY_DESCRIPTOR_REVISION_V1: u32 = 1;
const ERROR_PIPE_BUSY: i32 = 231;
const MAX_PIPE_BUSY_RETRIES: u32 = 20;

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an open Win32 token handle owned exclusively by this guard.
            // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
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
            // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
            unsafe {
                LocalFree(self.0.cast::<c_void>() as HLOCAL);
            }
        }
    }
}

pub(super) fn bind_windows(endpoint: &Path) -> Result<LocalIpcListener, IpcError> {
    let server = create_pipe_server(endpoint, true)?;
    Ok(LocalIpcListener {
        endpoint: endpoint.to_path_buf(),
        next_server: server,
    })
}

pub(super) async fn connect_windows(endpoint: &Path) -> Result<LocalIpcStream, IpcError> {
    let mut attempt = 0u32;
    loop {
        match ClientOptions::new().open(endpoint) {
            Ok(client) => return Ok(LocalIpcStream::WindowsClient(client)),
            Err(err)
                if err.raw_os_error() == Some(ERROR_PIPE_BUSY)
                    && attempt < MAX_PIPE_BUSY_RETRIES =>
            {
                attempt = attempt.saturating_add(1);
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            Err(err) => return Err(IpcError::Io(err)),
        }
    }
}

fn query_current_user_token_buf() -> Result<Vec<u64>, IpcError> {
    let mut token_handle: HANDLE = null_mut();
    // SAFETY: `GetCurrentProcess()` returns a pseudo-handle; `token_handle` receives the opened token.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token_handle) };
    if ok == 0 {
        // SAFETY: Reads thread-local Win32 error code immediately after failed Win32 call.
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        let code = unsafe { GetLastError() };
        return Err(IpcError::WindowsAcl(format!(
            "OpenProcessToken failed with Win32 error {code}"
        )));
    }
    let _token_guard = HandleGuard(token_handle);

    let mut needed: u32 = 0;
    // SAFETY: Querying required buffer length by passing null buffer and size 0.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    let _ = unsafe { GetTokenInformation(token_handle, TokenUser, null_mut(), 0, &raw mut needed) };
    // SAFETY: Reads Win32 error code immediately after `GetTokenInformation`.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    let err_code = unsafe { GetLastError() };
    if err_code != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
        return Err(IpcError::WindowsAcl(format!(
            "GetTokenInformation(size) failed with Win32 error {err_code}"
        )));
    }

    // `u64` storage keeps the buffer aligned for `TOKEN_USER`.
    let mut token_buf = vec![0u64; usize::try_from(needed).unwrap_or(usize::MAX).div_ceil(8)];
    // SAFETY: `token_buf` has at least `needed` writable bytes as returned by the prior size query.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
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
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        let code = unsafe { GetLastError() };
        return Err(IpcError::WindowsAcl(format!(
            "GetTokenInformation(TokenUser) failed with Win32 error {code}"
        )));
    }
    Ok(token_buf)
}

pub(super) fn create_pipe_server(
    endpoint: &Path,
    first_instance: bool,
) -> Result<NamedPipeServer, IpcError> {
    let token_buf = query_current_user_token_buf()?;

    // SAFETY: `token_buf` was populated with a valid `TOKEN_USER` structure by `GetTokenInformation`.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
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
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    let acl_status = unsafe { SetEntriesInAclW(1, &raw const ea, null(), &raw mut pacl) };
    if acl_status != 0 || pacl.is_null() {
        return Err(IpcError::WindowsAcl(format!(
            "SetEntriesInAclW failed with Win32 error {acl_status}"
        )));
    }
    let _acl_guard = LocalMemGuard(pacl);

    // SAFETY: `SECURITY_DESCRIPTOR` is immediately initialized by `InitializeSecurityDescriptor`.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    let mut sd: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    // SAFETY: `sd` points to aligned writable memory for a `SECURITY_DESCRIPTOR`.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    if unsafe {
        InitializeSecurityDescriptor((&raw mut sd).cast(), SECURITY_DESCRIPTOR_REVISION_V1)
    } == 0
    {
        // SAFETY: Reads Win32 error code immediately after failed Win32 call.
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        let code = unsafe { GetLastError() };
        return Err(IpcError::WindowsAcl(format!(
            "InitializeSecurityDescriptor failed with Win32 error {code}"
        )));
    }

    // SAFETY: Both `sd` and `pacl` are valid initialized Win32 security structures.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    if unsafe { SetSecurityDescriptorDacl((&raw mut sd).cast(), 1, pacl, 0) } == 0 {
        // SAFETY: Reads Win32 error code immediately after failed Win32 call.
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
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
        .access_outbound(true)
        .reject_remote_clients(true);

    // SAFETY: `sa` points to valid `SECURITY_ATTRIBUTES` + `SECURITY_DESCRIPTOR` + `ACL`
    // for the duration of the synchronous `CreateNamedPipeW` call.
    // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
    let server = unsafe {
        opts.create_with_security_attributes_raw(
            endpoint.as_os_str(),
            (&raw mut sa).cast::<c_void>(),
        )
    }
    .map_err(|err| {
        if first_instance && err.kind() == io::ErrorKind::PermissionDenied {
            IpcError::AlreadyRunning {
                path: endpoint.to_path_buf(),
            }
        } else {
            IpcError::Io(err)
        }
    })?;
    Ok(server)
}
