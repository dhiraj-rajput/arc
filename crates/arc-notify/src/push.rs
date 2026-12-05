//! Opt-in push webhook / ntfy adapter with privacy redaction (`H18`) and bounded retries (`H17`).

use std::fmt::{self, Write as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use crate::{
    BoxFuture, ChannelCapability, DeliveredAlert, NotificationPayload, Notifier, NotifyError,
};

static PUSH_SEQ: AtomicU64 = AtomicU64::new(1);

/// Configuration for opt-in webhook/ntfy push wake-up alerts (§6.2, `H17`–`H18`).
#[derive(Clone, Serialize, Deserialize)]
pub struct PushHookConfig {
    /// Target HTTP webhook URL (`http://host:port/path`).
    pub endpoint_url: String,
    /// Optional Bearer authorization token (redacted from `Debug`).
    pub auth_token: Option<String>,
    /// Privacy guard (`H18`): when `false` (default), NEVER transmits filenames or sender notes.
    pub include_filenames: bool,
    /// Maximum attempts on transient errors before failing without blocking (`H17`).
    pub max_retries: u8,
    /// Timeout per attempt in milliseconds.
    pub timeout_ms: u64,
}

impl fmt::Debug for PushHookConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushHookConfig")
            .field("endpoint_url", &self.endpoint_url)
            .field(
                "auth_token",
                &self.auth_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("include_filenames", &self.include_filenames)
            .field("max_retries", &self.max_retries)
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

impl Default for PushHookConfig {
    fn default() -> Self {
        Self {
            endpoint_url: String::new(),
            auth_token: None,
            include_filenames: false,
            max_retries: 3,
            timeout_ms: 2_000,
        }
    }
}

/// Sanitized JSON webhook body enforcing privacy rule `H18`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushBody {
    /// Event kind (`"offer"`, `"complete"`, `"failed"`, `"security"`).
    pub event: &'static str,
    /// Sender handle/label or transfer identifier (always sanitized).
    pub subject: String,
    /// Aggregate file count and size summary (omits exact names unless `include_filenames`).
    pub summary: String,
    /// Optional preview file names populated ONLY when `config.include_filenames == true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filenames: Option<Vec<String>>,
}

/// Builds a privacy-respecting [`PushBody`] (`H18`).
#[must_use]
pub fn build_push_body(payload: &NotificationPayload, config: &PushHookConfig) -> PushBody {
    match payload {
        NotificationPayload::IncomingOffer {
            sender_label,
            file_count,
            total_bytes,
            top_names,
            ..
        } => PushBody {
            event: "offer",
            subject: sender_label.clone(),
            summary: format!("{file_count} file(s), {total_bytes} B"),
            filenames: config.include_filenames.then(|| top_names.clone()),
        },
        NotificationPayload::TransferComplete { transfer_id, .. } => PushBody {
            event: "complete",
            subject: transfer_id.clone(),
            summary: if config.include_filenames {
                "Transfer complete".to_owned()
            } else {
                "Transfer finished".to_owned()
            },
            filenames: None,
        },
        NotificationPayload::TransferFailed {
            transfer_id,
            reason,
        } => PushBody {
            event: "failed",
            subject: transfer_id.clone(),
            summary: if config.include_filenames {
                reason.clone()
            } else {
                "Transfer failed".to_owned()
            },
            filenames: None,
        },
        NotificationPayload::SecurityAlert { summary } => PushBody {
            event: "security",
            subject: "arc".to_owned(),
            summary: summary.clone(),
            filenames: None,
        },
    }
}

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

impl PushTransport for HttpPushTransport {
    fn post_json<'a>(
        &'a self,
        url: &'a str,
        auth_token: Option<&'a str>,
        json_body: &'a str,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<(), NotifyError>> {
        Box::pin(async move {
            let stripped = url.strip_prefix("http://").ok_or_else(|| {
                NotifyError::InvalidConfig(format!("expected http:// URL: {url}"))
            })?;
            let (host_port, path) = match stripped.split_once('/') {
                Some((hp, rest)) => (hp, format!("/{rest}")),
                None => (stripped, "/".to_owned()),
            };
            let fut = async {
                let mut stream = TcpStream::connect(host_port)
                    .await
                    .map_err(|e| NotifyError::PushFailed(e.to_string()))?;
                let mut req = format!(
                    "POST {path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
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

                let mut buf = [0u8; 256];
                let n = stream
                    .read(&mut buf)
                    .await
                    .map_err(|e| NotifyError::PushFailed(e.to_string()))?;
                let head = String::from_utf8_lossy(&buf[..n]);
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
                    Err(err) => last_err = err,
                }
            }
            Err(last_err)
        })
    }
}
