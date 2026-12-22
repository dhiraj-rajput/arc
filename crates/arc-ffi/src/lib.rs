//! In-process Rust engine & C-ABI FFI bridge for mobile (Android/iOS) and embedded Flutter clients.
//!
//! Mobile OS sandboxes disallow detached background daemon processes, so `arc-ffi` embeds the
//! exact same `arcd` engine, `IrohTransport`, `ArcStore`, and JSON-RPC 2.0 dispatcher in-process
//! on an internal Tokio runtime and exposes a minimal 5-function C ABI (`arc_ffi_*`).

#![allow(unsafe_code)]

use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use arc_ipc::{
    JSONRPC_VERSION, JsonRpcErrorResponse, JsonRpcRequest, RPC_INTERNAL_ERROR, RPC_PARSE_ERROR,
};
use arc_transport_iroh::{MdnsMode, NetworkMode};
use arcd::{DaemonConfig, StartedDaemon, start_daemon};
use tokio::runtime::{Builder, Runtime};

/// Safe Rust wrapper owning an embedded `arcd` instance and Tokio runtime.
#[derive(Debug)]
pub struct EmbeddedArcNode {
    runtime: Runtime,
    daemon: Option<StartedDaemon>,
    last_event_seq: Mutex<u64>,
}

impl EmbeddedArcNode {
    /// Starts an embedded Arc engine storing state under `data_dir`.
    ///
    /// # Errors
    /// Returns an error string if the Tokio runtime or embedded `arcd` daemon fails to initialize.
    pub fn start(data_dir: &Path, lan_only: bool) -> Result<Self, String> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("arc-ffi")
            .build()
            .map_err(|e| format!("failed to build tokio runtime: {e}"))?;

        let ipc_path = embedded_ipc_path(data_dir);
        let cfg = DaemonConfig {
            mode: if lan_only {
                NetworkMode::LanOnly
            } else {
                NetworkMode::Hybrid
            },
            data_dir: Some(data_dir.to_path_buf()),
            ipc_path: Some(ipc_path),
            mdns: MdnsMode::ListenOnly,
            loopback_only: lan_only,
            ..DaemonConfig::default()
        };

        let daemon = runtime
            .block_on(start_daemon(cfg))
            .map_err(|e| format!("failed to start embedded arc node: {e}"))?;

        Ok(Self {
            runtime,
            daemon: Some(daemon),
            last_event_seq: Mutex::new(0),
        })
    }

    /// Dispatches a single JSON-RPC 2.0 request string directly in-process and returns the JSON response.
    #[must_use]
    pub fn rpc_json(&self, request_json: &str) -> String {
        let Some(daemon) = &self.daemon else {
            return error_json(RPC_INTERNAL_ERROR, "embedded arc node already stopped");
        };
        let req: JsonRpcRequest<serde_json::Value> = match serde_json::from_str(request_json) {
            Ok(r) => r,
            Err(err) => return error_json(RPC_PARSE_ERROR, &format!("invalid JSON-RPC: {err}")),
        };
        if req.jsonrpc != JSONRPC_VERSION {
            return error_json(RPC_PARSE_ERROR, "jsonrpc must equal \"2.0\"");
        }
        let ctx = Arc::clone(daemon.context());
        let resp = self
            .runtime
            .block_on(arcd::rpc::dispatch_in_process(&ctx, req));
        serde_json::to_string(&resp)
            .unwrap_or_else(|_| error_json(RPC_INTERNAL_ERROR, "failed to serialize response"))
    }

    /// Drains any new notification events since the last poll as a JSON array string (`[]` when empty).
    #[must_use]
    pub fn poll_events_json(&self) -> String {
        let Some(daemon) = &self.daemon else {
            return "[]".to_owned();
        };
        let mut cursor = self
            .last_event_seq
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (latest_seq, events) = daemon.engine.events().replay_since(*cursor);
        *cursor = latest_seq;
        serde_json::to_string(&events).unwrap_or_else(|_| "[]".to_owned())
    }

    /// Gracefully shuts down the embedded transport, store, and runtime.
    pub fn stop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            let _ = self.runtime.block_on(daemon.shutdown());
        }
    }
}

impl Drop for EmbeddedArcNode {
    fn drop(&mut self) {
        self.stop();
    }
}

fn embedded_ipc_path(data_dir: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        data_dir.join("embedded.sock")
    }
    #[cfg(windows)]
    {
        let pid = std::process::id();
        let hash = data_dir.to_string_lossy().bytes().fold(0_u64, |acc, b| {
            acc.wrapping_mul(31).wrapping_add(u64::from(b))
        });
        PathBuf::from(format!(r"\\.\pipe\arc-ffi-{pid}-{hash:x}"))
    }
}

fn error_json(code: i32, message: &str) -> String {
    let payload = JsonRpcErrorResponse::new(None, code, message.to_owned(), None);
    serde_json::to_string(&payload).unwrap_or_else(|_| {
        r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"internal error"}}"#
            .to_owned()
    })
}

fn into_c_string(s: String) -> *mut c_char {
    let sanitized = s.replace('\0', "");
    CString::new(sanitized)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// Opaque FFI handle returned by [`arc_ffi_start`] and freed by [`arc_ffi_stop`].
#[derive(Debug)]
pub struct ArcFfiHandle {
    node: EmbeddedArcNode,
}

/// Starts an embedded Arc engine under `data_dir_utf8` (`lan_only != 0` disables relays/WAN).
///
/// Returns `null` on invalid input or startup error. Must be freed with [`arc_ffi_stop`].
///
/// # Safety
/// `data_dir_utf8` must be a valid NUL-terminated UTF-8 string pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_ffi_start(
    data_dir_utf8: *const c_char,
    lan_only: u8,
) -> *mut ArcFfiHandle {
    if data_dir_utf8.is_null() {
        return std::ptr::null_mut();
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller guarantees `data_dir_utf8` is a valid NUL-terminated C string.
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        let raw = unsafe { CStr::from_ptr(data_dir_utf8) };
        let Ok(dir_str) = raw.to_str() else {
            return std::ptr::null_mut();
        };
        match EmbeddedArcNode::start(Path::new(dir_str), lan_only != 0) {
            Ok(node) => Box::into_raw(Box::new(ArcFfiHandle { node })),
            Err(_) => std::ptr::null_mut(),
        }
    }));
    result.unwrap_or(std::ptr::null_mut())
}

/// Executes one JSON-RPC 2.0 request in-process and returns a newly allocated UTF-8 JSON response.
///
/// The returned string must be freed with [`arc_ffi_free_string`].
///
/// # Safety
/// `handle` must come from [`arc_ffi_start`] and `request_json_utf8` must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_ffi_rpc(
    handle: *mut ArcFfiHandle,
    request_json_utf8: *const c_char,
) -> *mut c_char {
    if handle.is_null() || request_json_utf8.is_null() {
        return into_c_string(error_json(RPC_PARSE_ERROR, "null FFI argument"));
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Validated non-null pointers per FFI contract.
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        let h = unsafe { &*handle };
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        let raw = unsafe { CStr::from_ptr(request_json_utf8) };
        match raw.to_str() {
            Ok(req) => into_c_string(h.node.rpc_json(req)),
            Err(_) => into_c_string(error_json(RPC_PARSE_ERROR, "request is not valid UTF-8")),
        }
    }));
    result.unwrap_or_else(|_| into_c_string(error_json(RPC_INTERNAL_ERROR, "FFI panic")))
}

/// Drains buffered notification events since the last poll as a JSON array string (`[]` when empty).
///
/// The returned string must be freed with [`arc_ffi_free_string`].
///
/// # Safety
/// `handle` must come from [`arc_ffi_start`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_ffi_poll_events(handle: *mut ArcFfiHandle) -> *mut c_char {
    if handle.is_null() {
        return into_c_string("[]".to_owned());
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Validated non-null handle per FFI contract.
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        let h = unsafe { &*handle };
        into_c_string(h.node.poll_events_json())
    }));
    result.unwrap_or_else(|_| into_c_string("[]".to_owned()))
}

/// Frees a UTF-8 C string returned by [`arc_ffi_rpc`] or [`arc_ffi_poll_events`].
///
/// # Safety
/// `ptr` must be either `null` or a pointer previously returned by `arc_ffi_rpc`/`arc_ffi_poll_events`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_ffi_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        // SAFETY: Pointer originated from `CString::into_raw` inside this crate.
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        let _ = unsafe { CString::from_raw(ptr) };
    }
}

/// Shuts down and frees an [`ArcFfiHandle`] created by [`arc_ffi_start`].
///
/// # Safety
/// `handle` must be either `null` or a valid handle that has not already been stopped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_ffi_stop(handle: *mut ArcFfiHandle) {
    if !handle.is_null() {
        // SAFETY: Pointer originated from `Box::into_raw` in `arc_ffi_start`.
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage
        let mut boxed = unsafe { Box::from_raw(handle) };
        boxed.node.stop();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn embedded_node_dispatches_handshake_whoami_and_status() {
        let tmp = TempDir::new().unwrap();
        let mut node = EmbeddedArcNode::start(tmp.path(), true).unwrap();

        let hs = node.rpc_json(
            r#"{"jsonrpc":"2.0","id":1,"method":"handshake","params":{"clientVersion":"0.1.0","protocolVersion":1}}"#,
        );
        let hs_val: serde_json::Value = serde_json::from_str(&hs).unwrap();
        assert_eq!(hs_val["result"]["protocolVersion"], 1);

        let whoami = node.rpc_json(r#"{"jsonrpc":"2.0","id":2,"method":"identity.whoami"}"#);
        let whoami_val: serde_json::Value = serde_json::from_str(&whoami).unwrap();
        assert!(
            whoami_val["result"]["handle"]
                .as_str()
                .unwrap()
                .starts_with('@')
        );

        let events = node.poll_events_json();
        assert!(events.starts_with('['));

        node.stop();
    }
}
