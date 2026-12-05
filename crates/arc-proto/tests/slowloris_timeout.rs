#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use arc_proto::{ProtoError, read_frame_with_timeout};
use tokio::io::{AsyncRead, ReadBuf};

/// Simulates a Slowloris peer dripping 1 byte every 1 second.
struct SlowlorisReader {
    data: Vec<u8>,
    pos: usize,
    delay: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl SlowlorisReader {
    fn new(data: Vec<u8>) -> Self {
        Self {
            data,
            pos: 0,
            delay: None,
        }
    }
}

impl AsyncRead for SlowlorisReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.pos >= self.data.len() {
            return Poll::Ready(Ok(()));
        }

        if self.delay.is_none() {
            // Yield the very first byte immediately, then wait 1s between subsequent bytes.
            if self.pos == 0 {
                let byte = self.data[0];
                buf.put_slice(&[byte]);
                self.pos = 1;
                self.delay = Some(Box::pin(tokio::time::sleep(Duration::from_secs(1))));
                return Poll::Ready(Ok(()));
            }
            self.delay = Some(Box::pin(tokio::time::sleep(Duration::from_secs(1))));
        }

        if let Some(sleep) = self.delay.as_mut() {
            match sleep.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(()) => {
                    let byte = self.data[self.pos];
                    buf.put_slice(&[byte]);
                    self.pos = self.pos.saturating_add(1);
                    self.delay = Some(Box::pin(tokio::time::sleep(Duration::from_secs(1))));
                    return Poll::Ready(Ok(()));
                }
            }
        }

        Poll::Pending
    }
}

#[tokio::test]
async fn a13_slowloris_one_byte_per_second_times_out_cleanly() {
    let mut payload = Vec::from(16u32.to_be_bytes());
    payload.extend_from_slice(&[0xAAu8; 16]);
    let mut slow = SlowlorisReader::new(payload);

    let err = read_frame_with_timeout(&mut slow, Duration::from_millis(30))
        .await
        .unwrap_err();
    assert!(matches!(err, ProtoError::Timeout));
}
