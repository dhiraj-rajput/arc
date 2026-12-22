#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Notification router, sanitization (`H10`–`H11`), fallback (`H03`–`H07`),
//! push privacy & retry caps (`H17`–`H18`), and first-answer-wins dismissal (`F02`).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use arc_notify::{
    BoxFuture, ChannelCapability, DeliveredAlert, DesktopNotifier, NotificationAction,
    NotificationPayload, NotificationRouter, Notifier, NotifyError, PushHookConfig,
    PushHookNotifier, PushTransport, TerminalBellNotifier, interpret_click_action,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

struct MockButtonChannel {
    id: &'static str,
    dismiss_calls: Arc<AtomicUsize>,
}

impl Notifier for MockButtonChannel {
    fn id(&self) -> &'static str {
        self.id
    }

    fn capabilities(&self) -> BoxFuture<'_, ChannelCapability> {
        Box::pin(async {
            ChannelCapability {
                supports_buttons: true,
                available: true,
            }
        })
    }

    fn notify(
        &self,
        _payload: &NotificationPayload,
    ) -> BoxFuture<'_, Result<DeliveredAlert, NotifyError>> {
        let ch_id = self.id.to_owned();
        Box::pin(async move {
            Ok(DeliveredAlert {
                channel_id: ch_id,
                external_id: "ext-42".to_owned(),
                buttons_shown: true,
            })
        })
    }

    fn dismiss(&self, _external_id: &str) -> BoxFuture<'_, Result<(), NotifyError>> {
        self.dismiss_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

struct FailingPushTransport {
    attempts: Arc<AtomicUsize>,
}

impl PushTransport for FailingPushTransport {
    fn post_json<'a>(
        &'a self,
        _url: &'a str,
        _auth_token: Option<&'a str>,
        _json_body: &'a str,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<(), NotifyError>> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(NotifyError::PushFailed("ntfy 503".to_owned())) })
    }
}

#[test]
fn h07_h10_h11_sanitization_and_banner_click_never_accepts() {
    let offer_id = [9u8; 16];
    let payload = NotificationPayload::incoming_offer(
        offer_id,
        "Alice\x1b[31mEvil",
        1,
        1024,
        &["safe\u{202E}gpj.exe".to_owned()],
        Some("note\x07\x1b]0;pwn\x07"),
    );

    match payload {
        NotificationPayload::IncomingOffer {
            sender_label,
            top_names,
            note,
            ..
        } => {
            assert!(!sender_label.contains('\x1b'));
            assert!(!top_names[0].contains('\u{202E}'));
            assert!(!note.unwrap().contains('\x1b'));
        }
        _ => panic!("expected IncomingOffer"),
    }

    // Rule H07: clicking a plain banner (None or "default") NEVER returns Accept.
    assert_eq!(
        interpret_click_action(offer_id, None),
        NotificationAction::OpenDetails { offer_id }
    );
    assert_eq!(
        interpret_click_action(offer_id, Some("default")),
        NotificationAction::OpenDetails { offer_id }
    );
    assert_eq!(
        interpret_click_action(offer_id, Some("accept")),
        NotificationAction::Accept { offer_id }
    );
    assert_eq!(
        interpret_click_action(offer_id, Some("decline")),
        NotificationAction::Decline { offer_id }
    );
}

#[tokio::test]
async fn h03_h04_h06_f02_router_graceful_fallback_and_first_answer_wins() {
    let bell = Arc::new(TerminalBellNotifier::new(false));
    let mut suppressed_desktop = DesktopNotifier::new();
    suppressed_desktop.focus_mode_suppressed = true;
    let dismiss_count = Arc::new(AtomicUsize::new(0));
    let tui_channel = Arc::new(MockButtonChannel {
        id: "tui",
        dismiss_calls: Arc::clone(&dismiss_count),
    });

    let router = NotificationRouter::new(vec![
        Arc::new(suppressed_desktop),
        Arc::clone(&bell) as Arc<dyn Notifier>,
        tui_channel,
    ]);

    let offer_id = [5u8; 16];
    let payload = NotificationPayload::incoming_offer(
        offer_id,
        "@bob-1234",
        2,
        2048,
        &["photo.png".to_owned()],
        None,
    );
    let report = router.dispatch(&payload).await;
    assert_eq!(report.delivered.len(), 2);
    assert_eq!(report.degraded.len(), 1);
    assert_eq!(bell.recorded_messages().len(), 1);

    // First answer wins (`F02`) and dismisses remaining channels; second answer loses.
    assert!(
        router
            .resolve_offer_action(NotificationAction::Accept { offer_id })
            .await
    );
    assert_eq!(dismiss_count.load(Ordering::SeqCst), 1);
    assert!(
        !router
            .resolve_offer_action(NotificationAction::Decline { offer_id })
            .await
    );
}

#[tokio::test]
async fn h17_h18_push_hook_privacy_and_bounded_retries() {
    // H17: failing webhook retries up to max_retries then surfaces clean non-fatal error.
    let attempts = Arc::new(AtomicUsize::new(0));
    let failing = PushHookNotifier::new(
        PushHookConfig {
            endpoint_url: "http://127.0.0.1:9/hook".to_owned(),
            max_retries: 3,
            ..PushHookConfig::default()
        },
        Arc::new(FailingPushTransport {
            attempts: Arc::clone(&attempts),
        }),
    );

    let payload = NotificationPayload::incoming_offer(
        [1u8; 16],
        "@alice-7F3A",
        1,
        500,
        &["secret-payroll.csv".to_owned()],
        Some("private"),
    );
    assert!(matches!(
        failing.notify(&payload).await,
        Err(NotifyError::PushFailed(_))
    ));
    assert_eq!(attempts.load(Ordering::SeqCst), 3);

    // H18: real local HTTP receiver verifies filenames are omitted unless opted in.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let n = sock.read(&mut buf).await.unwrap();
        sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            .await
            .unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    });

    let hook = PushHookNotifier::with_http(PushHookConfig {
        endpoint_url: format!("http://{addr}/ntfy"),
        include_filenames: false,
        max_retries: 1,
        ..PushHookConfig::default()
    });
    let alert = hook.notify(&payload).await.unwrap();
    assert_eq!(alert.channel_id, "push-hook");

    let raw_http = srv.await.unwrap();
    assert!(!raw_http.contains("secret-payroll.csv"));
    assert!(!raw_http.contains("private"));
}

#[tokio::test]
async fn desktop_bell_push_all_payloads_and_error_edges() {
    let bell = TerminalBellNotifier::new(false);
    assert_eq!(bell.id(), "terminal-bell");
    assert!(bell.capabilities().await.available);

    let payloads = [
        NotificationPayload::incoming_offer([7u8; 16], "@peer", 2, 1024, &[], None),
        NotificationPayload::transfer_complete("tx-1", "report.pdf", "/downloads"),
        NotificationPayload::transfer_failed("tx-2", "connection reset"),
        NotificationPayload::security_alert("new device verified"),
    ];
    for p in &payloads {
        bell.notify(p).await.unwrap();
    }
    assert_eq!(bell.recorded_messages().len(), 4);

    // Desktop notifier Focus Mode simulation and non-D-Bus graceful Unavailable fallback.
    let suppressed = DesktopNotifier {
        focus_mode_suppressed: true,
    };
    assert_eq!(suppressed.id(), "desktop");
    assert!(!suppressed.capabilities().await.available);
    assert!(matches!(
        suppressed.notify(&payloads[1]).await,
        Err(NotifyError::Suppressed(_))
    ));
    let default_desktop = DesktopNotifier::default();
    let _ = default_desktop.notify(&payloads[3]).await;

    // PushHookConfig Debug redaction, include_filenames=true body, auth header, non-2xx & bad scheme.
    let cfg = PushHookConfig {
        endpoint_url: "https://example.invalid/hook".to_owned(),
        auth_token: Some("top-secret-bearer".to_owned()),
        include_filenames: true,
        max_retries: 1,
        timeout_ms: 500,
    };
    assert!(!format!("{cfg:?}").contains("top-secret-bearer"));
    let https_hook = PushHookNotifier::with_http(cfg);
    assert!(matches!(
        https_hook.notify(&payloads[1]).await,
        Err(NotifyError::InvalidConfig(_))
    ));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let n = sock.read(&mut buf).await.unwrap();
        sock.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    });
    let err_hook = PushHookNotifier::with_http(PushHookConfig {
        endpoint_url: format!("http://{addr}/fail"),
        auth_token: Some("bearer-xyz".to_owned()),
        include_filenames: true,
        max_retries: 1,
        timeout_ms: 1_000,
    });
    assert!(matches!(
        err_hook.notify(&payloads[2]).await,
        Err(NotifyError::PushFailed(_))
    ));
    assert!(
        srv.await
            .unwrap()
            .contains("Authorization: Bearer bearer-xyz")
    );

    // Router handles unknown offer action resolution cleanly.
    let router = NotificationRouter::new(vec![Arc::new(TerminalBellNotifier::new(false))]);
    assert!(
        !router
            .resolve_offer_action(NotificationAction::OpenDetails {
                offer_id: [9u8; 16]
            })
            .await
    );
    assert_eq!(router.dispatch(&payloads[3]).await.delivered.len(), 1);
}

#[tokio::test]
async fn push_redacted_variants_bell_stdout_and_timeout() {
    let payloads = [
        NotificationPayload::transfer_complete("tx-1", "report.pdf", "/downloads"),
        NotificationPayload::transfer_failed("tx-2", "connection reset"),
        NotificationPayload::security_alert("new device verified"),
    ];
    let bell_out = TerminalBellNotifier::new(true);
    let _ = bell_out.notify(&payloads[0]).await.unwrap();

    let redacted_cfg = PushHookConfig {
        include_filenames: false,
        ..PushHookConfig::default()
    };
    let c_body = arc_notify::push::build_push_body(&payloads[0], &redacted_cfg);
    let f_body = arc_notify::push::build_push_body(&payloads[1], &redacted_cfg);
    let s_body = arc_notify::push::build_push_body(&payloads[2], &redacted_cfg);
    assert_eq!(c_body.event, "complete");
    assert_eq!(f_body.summary, "Transfer failed");
    assert_eq!(s_body.event, "security");

    let slow_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_addr = slow_listener.local_addr().unwrap();
    let _slow = tokio::spawn(async move {
        let (_s, _) = slow_listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    let slow_hook = PushHookNotifier::with_http(PushHookConfig {
        endpoint_url: format!("http://{slow_addr}"),
        timeout_ms: 20,
        max_retries: 1,
        ..PushHookConfig::default()
    });
    assert!(matches!(
        slow_hook.notify(&payloads[2]).await,
        Err(NotifyError::PushFailed(_))
    ));
}

struct InvalidConfigPushTransport {
    attempts: Arc<AtomicUsize>,
}

impl PushTransport for InvalidConfigPushTransport {
    fn post_json<'a>(
        &'a self,
        _url: &'a str,
        _auth_token: Option<&'a str>,
        _json_body: &'a str,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<(), NotifyError>> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(NotifyError::InvalidConfig("bad url".to_owned())) })
    }
}

#[tokio::test]
async fn push_rejects_header_injection_and_does_not_retry_invalid_config() {
    let payload = NotificationPayload::security_alert("check");

    // CR/LF in path or auth token must be rejected as InvalidConfig.
    let bad_path = PushHookNotifier::with_http(PushHookConfig {
        endpoint_url: "http://127.0.0.1:80/hook\r\nX-Injected: 1".to_owned(),
        max_retries: 3,
        ..PushHookConfig::default()
    });
    assert!(matches!(
        bad_path.notify(&payload).await,
        Err(NotifyError::InvalidConfig(_))
    ));

    let bad_token = PushHookNotifier::with_http(PushHookConfig {
        endpoint_url: "http://127.0.0.1:80/hook".to_owned(),
        auth_token: Some("tok\r\nX-Evil: 1".to_owned()),
        max_retries: 3,
        ..PushHookConfig::default()
    });
    assert!(matches!(
        bad_token.notify(&payload).await,
        Err(NotifyError::InvalidConfig(_))
    ));

    // InvalidConfig must not be retried even when max_retries > 1.
    let attempts = Arc::new(AtomicUsize::new(0));
    let notifier = PushHookNotifier::new(
        PushHookConfig {
            endpoint_url: "http://127.0.0.1:9/hook".to_owned(),
            max_retries: 5,
            ..PushHookConfig::default()
        },
        Arc::new(InvalidConfigPushTransport {
            attempts: Arc::clone(&attempts),
        }),
    );
    assert!(matches!(
        notifier.notify(&payload).await,
        Err(NotifyError::InvalidConfig(_))
    ));
    assert_eq!(attempts.load(Ordering::SeqCst), 1);

    // TerminalBellNotifier caps recorded history at 64 entries.
    let bell = TerminalBellNotifier::new(false);
    for idx in 0..80 {
        let p = NotificationPayload::security_alert(&format!("msg-{idx}"));
        bell.notify(&p).await.unwrap();
    }
    let msgs = bell.recorded_messages();
    assert_eq!(msgs.len(), 64);
    assert!(msgs.last().unwrap().contains("msg-79"));
}

#[tokio::test]
async fn http_push_handles_chunked_status_errors_and_invalid_urls() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let payload = NotificationPayload::security_alert("http test");

    // Non-http schemes and empty host rejected as InvalidConfig.
    for bad_url in [
        "https://example.com/hook",
        "http:///only-path",
        "http://",
        "ftp://127.0.0.1/hook",
    ] {
        let hook = PushHookNotifier::with_http(PushHookConfig {
            endpoint_url: bad_url.to_owned(),
            max_retries: 2,
            ..PushHookConfig::default()
        });
        assert!(matches!(
            hook.notify(&payload).await,
            Err(NotifyError::InvalidConfig(_))
        ));
    }

    // Chunked 200 OK response (split byte-by-byte across reads) succeeds.
    let ok_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ok_addr = ok_listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = ok_listener.accept().await.unwrap();
        let mut req_buf = [0u8; 512];
        let _ = stream.read(&mut req_buf).await;
        for chunk in [
            b"HTTP/1.1 ".as_slice(),
            b"200 OK\r\n",
            b"Content-Length: 0\r\n\r\n",
        ] {
            let _ = stream.write_all(chunk).await;
            let _ = stream.flush().await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let ok_hook = PushHookNotifier::with_http(PushHookConfig {
        endpoint_url: format!("http://{ok_addr}/notify"),
        auth_token: Some("valid-token".to_owned()),
        timeout_ms: 2_000,
        max_retries: 1,
        ..PushHookConfig::default()
    });
    ok_hook.notify(&payload).await.unwrap();
    server.await.unwrap();

    // 500 Internal Server Error returns PushFailed.
    let err_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let err_addr = err_listener.local_addr().unwrap();
    let err_server = tokio::spawn(async move {
        let (mut stream, _) = err_listener.accept().await.unwrap();
        let mut req_buf = [0u8; 512];
        let _ = stream.read(&mut req_buf).await;
        let _ = stream
            .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n")
            .await;
    });
    let err_hook = PushHookNotifier::with_http(PushHookConfig {
        endpoint_url: format!("http://{err_addr}/notify"),
        timeout_ms: 2_000,
        max_retries: 1,
        ..PushHookConfig::default()
    });
    assert!(matches!(
        err_hook.notify(&payload).await,
        Err(NotifyError::PushFailed(_))
    ));
    err_server.await.unwrap();
}

#[tokio::test]
async fn http_push_ipv6_url_edges_header_injection_and_truncated_reply() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let payload = NotificationPayload::security_alert("edge test");

    // Malformed IPv6, invalid port, and CRLF header injection are rejected as InvalidConfig.
    for bad_url in [
        "http://[::1/hook",
        "http://[::1]:abc/hook",
        "http://127.0.0.1:notaport/hook",
        "http://127.0.0.1:80/bad\r\nX-Inject: 1",
    ] {
        let hook = PushHookNotifier::with_http(PushHookConfig {
            endpoint_url: bad_url.to_owned(),
            max_retries: 1,
            ..PushHookConfig::default()
        });
        assert!(matches!(
            hook.notify(&payload).await,
            Err(NotifyError::InvalidConfig(_))
        ));
    }

    // CRLF in auth token is rejected before connecting.
    let bad_tok = PushHookNotifier::with_http(PushHookConfig {
        endpoint_url: "http://127.0.0.1:80/hook".to_owned(),
        auth_token: Some("tok\r\nEvil: 1".to_owned()),
        max_retries: 1,
        ..PushHookConfig::default()
    });
    assert!(matches!(
        bad_tok.notify(&payload).await,
        Err(NotifyError::InvalidConfig(_))
    ));

    // Valid IPv6 loopback listener exercises bracketed host:port path and empty/EOF reply handling.
    if let Ok(v6_listener) = TcpListener::bind("[::1]:0").await {
        let v6_addr = v6_listener.local_addr().unwrap();
        let v6_srv = tokio::spawn(async move {
            let (mut stream, _) = v6_listener.accept().await.unwrap();
            let mut req_buf = [0u8; 512];
            let _ = stream.read(&mut req_buf).await;
            // Close immediately without status line to hit truncated/EOF reply branch.
            let _ = stream.shutdown().await;
        });
        let v6_hook = PushHookNotifier::with_http(PushHookConfig {
            endpoint_url: format!("http://{v6_addr}/v6"),
            timeout_ms: 2_000,
            max_retries: 1,
            ..PushHookConfig::default()
        });
        assert!(matches!(
            v6_hook.notify(&payload).await,
            Err(NotifyError::PushFailed(_))
        ));
        v6_srv.await.unwrap();
    }
}
