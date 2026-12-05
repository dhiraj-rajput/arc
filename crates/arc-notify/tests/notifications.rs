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
