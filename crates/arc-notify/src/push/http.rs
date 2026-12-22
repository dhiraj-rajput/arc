//! HTTP/1.1 push webhook transport and bounded-retry notifier (`H17`).

use std::fmt::{self, Write as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use crate::push::payload::{PushHookConfig, build_push_body};
use crate::{
    BoxFuture, ChannelCapability, DeliveredAlert, NotificationPayload, Notifier, NotifyError,
};

static PUSH_SEQ: AtomicU64 = AtomicU64::new(1);

/// Minimal HTTP transport abstraction for push delivery tests and hooks.
pub trait PushTransport: Send + Sync {
    /// Sends a serialized JSON payload via HTTP POST, returning `Ok(())` on `2xx` status.
    fn post_json<'a>(
        &'a self,
        url: &'a str,
        auth_token: Option<&'a str>,
        json_body: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<(), NotifyError>>;
}

/// Lightweight pure-Rust `tokio::net::TcpStream` HTTP/1.1 POST transport for plain `http://` webhooks.
#[derive(Debug, Default, Clone, Copy)]
pub struct HttpPushTransport;

fn reject_header_control_chars(field: &str, value: &str) -> Result<(), NotifyError> {
    if value.contains(['\r', '\n', '\0']) {
        return Err(NotifyError::InvalidConfig(format!(
            "push {field} contains forbidden control characters"
        )));
    }
    Ok(())
}

fn parse_http_url(url: &str) -> Result<(String, String, String), NotifyError> {
    let stripped = url
        .strip_prefix("http://")
        .ok_or_else(|| NotifyError::InvalidConfig(format!("expected http:// URL: {url}")))?;
    let (host_port, path) = match stripped.split_once('/') {
        Some((hp, rest)) => (hp, format!("/{rest}")),
        None => (stripped, "/".to_owned()),
    };
    reject_header_control_chars("host", host_port)?;
    reject_header_control_chars("path", &path)?;
    let connect_addr = resolve_connect_addr(host_port)?;
    Ok((connect_addr, host_port.to_owned(), path))
}

fn resolve_connect_addr(host_port: &str) -> Result<String, NotifyError> {
    if host_port.is_empty() {
        return Err(NotifyError::InvalidConfig(
            "push URL is missing host".to_owned(),
        ));
    }
    if host_port.starts_with('[') {
        let Some(end_bracket) = host_port.find(']') else {
            return Err(NotifyError::InvalidConfig(format!(
                "malformed IPv6 host in push URL: {host_port}"
            )));
        };
        let after = host_port.get(end_bracket.saturating_add(1)..).unwrap_or("");
        if after.is_empty() {
            return Ok(format!("{host_port}:80"));
        }
        if let Some(port) = after.strip_prefix(':')
            && !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
        {
            return Ok(host_port.to_owned());
        }
        return Err(NotifyError::InvalidConfig(format!(
            "invalid port in push URL: {host_port}"
        )));
    }
    if let Some((host, port)) = host_port.rsplit_once(':') {
        if host.is_empty() || port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(NotifyError::InvalidConfig(format!(
                "invalid host:port in push URL: {host_port}"
            )));
        }
        return Ok(host_port.to_owned());
    }
    Ok(format!("{host_port}:80"))
}

impl PushTransport for HttpPushTransport {
    fn post_json<'a>(
        &'a self,
        url: &'a str,
        auth_token: Option<&'a str>,
        json_body: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<(), NotifyError>> {
        Box::pin(async move {
            let (connect_addr, host_header, path) = parse_http_url(url)?;
            if let Some(tok) = auth_token {
                reject_header_control_chars("auth_token", tok)?;
            }

            let fut = async {
                let mut stream = TcpStream::connect(&connect_addr)
                    .await
                    .map_err(|e| NotifyError::PushFailed(e.to_string()))?;
                let mut req = format!(
                    "POST {path} HTTP/1.1\r\nHost: {host_header}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    json_body.len()
                );
                if let Some(tok) = auth_token {
                    let _ = write!(req, "Authorization: Bearer {tok}\r\n");
                }
                req.push_str("\r\n");
                req.push_str(json_body);

                stream
                    .write_all(req.as_bytes())
                    .await
                    .map_err(|e| NotifyError::PushFailed(e.to_string()))?;

                let mut buf = [0u8; 512];
                let mut total = 0usize;
                while total < buf.len() {
                    let Some(dst) = buf.get_mut(total..) else {
                        break;
                    };
                    let n = stream
                        .read(dst)
                        .await
                        .map_err(|e| NotifyError::PushFailed(e.to_string()))?;
                    if n == 0 {
                        break;
                    }
                    total = total.saturating_add(n);
                    if buf
                        .get(..total)
                        .is_some_and(|s| s.windows(2).any(|w| w == b"\r\n") || s.contains(&b'\n'))
                    {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(buf.get(..total).unwrap_or(&[]));
                let status_ok = head.starts_with("HTTP/1.1 2") || head.starts_with("HTTP/1.0 2");
                if !status_ok {
                    return Err(NotifyError::PushFailed(format!(
                        "unexpected HTTP response: {}",
                        head.lines().next().unwrap_or("<empty>")
                    )));
                }
                Ok(())
            };
            tokio::time::timeout(timeout, fut)
                .await
                .map_err(|_| NotifyError::PushFailed("push request timed out".to_owned()))?
        })
    }
}

/// Opt-in push webhook notifier honoring retry cap (`H17`) and filename privacy (`H18`).
pub struct PushHookNotifier {
    config: PushHookConfig,
    transport: Arc<dyn PushTransport>,
}

impl fmt::Debug for PushHookNotifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushHookNotifier")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl PushHookNotifier {
    /// Creates a new [`PushHookNotifier`] backed by `transport`.
    #[must_use]
    pub fn new(config: PushHookConfig, transport: Arc<dyn PushTransport>) -> Self {
        Self { config, transport }
    }

    /// Creates a [`PushHookNotifier`] using the built-in [`HttpPushTransport`].
    #[must_use]
    pub fn with_http(config: PushHookConfig) -> Self {
        Self::new(config, Arc::new(HttpPushTransport))
    }
}

impl Notifier for PushHookNotifier {
    fn id(&self) -> &'static str {
        "push-hook"
    }

    fn capabilities(&self) -> BoxFuture<'_, ChannelCapability> {
        let available = !self.config.endpoint_url.is_empty();
        Box::pin(async move {
            ChannelCapability {
                supports_buttons: false,
                available,
            }
        })
    }

    fn notify(
        &self,
        payload: &NotificationPayload,
    ) -> BoxFuture<'_, Result<DeliveredAlert, NotifyError>> {
        let body = build_push_body(payload, &self.config);
        let url = self.config.endpoint_url.clone();
        let token = self.config.auth_token.clone();
        let retries = self.config.max_retries.max(1);
        let timeout = Duration::from_millis(self.config.timeout_ms.max(100));
        let transport = Arc::clone(&self.transport);

        Box::pin(async move {
            let json = serde_json::to_string(&body)
                .map_err(|e| NotifyError::InvalidConfig(e.to_string()))?;
            let mut last_err = NotifyError::PushFailed("no attempts run".to_owned());
            for attempt in 0..retries {
                if attempt > 0 {
                    let backoff = Duration::from_millis(50u64.saturating_mul(u64::from(attempt)));
                    tokio::time::sleep(backoff).await;
                }
                match transport
                    .post_json(&url, token.as_deref(), &json, timeout)
                    .await
                {
                    Ok(()) => {
                        let seq = PUSH_SEQ.fetch_add(1, Ordering::Relaxed);
                        return Ok(DeliveredAlert {
                            channel_id: "push-hook".to_owned(),
                            external_id: format!("push-{seq}"),
                            buttons_shown: false,
                        });
                    }
                    Err(err @ NotifyError::InvalidConfig(_)) => return Err(err),
                    Err(err) => last_err = err,
                }
            }
            Err(last_err)
        })
    }
}
