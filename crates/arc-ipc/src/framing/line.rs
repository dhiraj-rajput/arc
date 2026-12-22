//! Bounded NDJSON line reader and writer (`I05`).

use serde::Serialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::IpcError;

/// Maximum newline-delimited JSON-RPC message length in bytes (1 MiB, matching `ipc-client.ts`).
pub const MAX_IPC_LINE_BYTES: usize = 1_048_576;

/// Bounded byte budget for draining the remainder of an oversized line to resynchronize framing
/// without letting an unbounded no-newline flood consume memory or CPU (`I05`).
const OVERSIZED_DRAIN_BUDGET: usize = 32_768;

/// Reads a single newline-delimited line up to `max_bytes`, failing *before* buffering past `max_bytes` (`I05`).
///
/// Returns `Ok(None)` on clean EOF with zero buffered bytes.
pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, IpcError> {
    let mut buf = Vec::new();

    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }

        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let new_len = buf
                .len()
                .checked_add(nl_pos)
                .ok_or(IpcError::LineTooLarge { max: max_bytes })?;
            if new_len > max_bytes {
                reader.consume(nl_pos.saturating_add(1));
                return Err(IpcError::LineTooLarge { max: max_bytes });
            }
            if let Some(slice) = available.get(..nl_pos) {
                buf.extend_from_slice(slice);
            }
            reader.consume(nl_pos.saturating_add(1));
            break;
        }

        let new_len = buf
            .len()
            .checked_add(available.len())
            .ok_or(IpcError::LineTooLarge { max: max_bytes })?;
        if new_len > max_bytes {
            let consumed = available.len();
            reader.consume(consumed);
            drain_until_newline(reader, OVERSIZED_DRAIN_BUDGET).await;
            return Err(IpcError::LineTooLarge { max: max_bytes });
        }
        buf.extend_from_slice(available);
        let consumed = available.len();
        reader.consume(consumed);
    }

    if buf.last() == Some(&b'\r') {
        buf.pop();
    }

    String::from_utf8(buf)
        .map(Some)
        .map_err(|_| IpcError::InvalidEnvelope("IPC line is not valid UTF-8".to_owned()))
}

async fn drain_until_newline<R: AsyncBufRead + Unpin>(reader: &mut R, budget: usize) {
    let mut drained = 0usize;
    while drained < budget {
        let Ok(available) = reader.fill_buf().await else {
            return;
        };
        if available.is_empty() {
            return;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            reader.consume(nl_pos.saturating_add(1));
            return;
        }
        let step = available.len();
        reader.consume(step);
        drained = drained.saturating_add(step);
    }
}

/// Serializes `value` as a single NDJSON line and writes it if within [`MAX_IPC_LINE_BYTES`].
pub async fn write_json_line<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    value: &T,
) -> Result<(), IpcError> {
    let mut bytes = serde_json::to_vec(value)?;
    let total_len = bytes.len().checked_add(1).ok_or(IpcError::LineTooLarge {
        max: MAX_IPC_LINE_BYTES,
    })?;
    if total_len > MAX_IPC_LINE_BYTES {
        return Err(IpcError::LineTooLarge {
            max: MAX_IPC_LINE_BYTES,
        });
    }
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}
