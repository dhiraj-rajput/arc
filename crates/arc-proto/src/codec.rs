//! Length-prefixed async framing over `tokio::io`.

use std::io;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::ProtoError;
use crate::types::{MAX_FRAME_BYTES, WireMessage};

/// Encodes, validates, and writes a length-prefixed [`WireMessage`] frame.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &WireMessage,
) -> Result<(), ProtoError> {
    msg.validate()?;
    let payload = postcard::to_allocvec(msg).map_err(|e| ProtoError::Encode(e.to_string()))?;
    if payload.is_empty() {
        return Err(ProtoError::EmptyFrame);
    }
    if payload.len() > MAX_FRAME_BYTES {
        return Err(ProtoError::FrameTooLarge {
            len: payload.len(),
            max: MAX_FRAME_BYTES,
        });
    }
    let len_u32 = u32::try_from(payload.len()).map_err(|_| ProtoError::FrameTooLarge {
        len: payload.len(),
        max: MAX_FRAME_BYTES,
    })?;
    writer.write_all(&len_u32.to_be_bytes()).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads and validates a length-prefixed [`WireMessage`] frame.
///
/// Validates `0 < len <= MAX_FRAME_BYTES` **before** allocating the frame buffer.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<WireMessage, ProtoError> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(ProtoError::TruncatedFrame);
        }
        Err(e) => return Err(ProtoError::Io(e)),
    }

    let len =
        usize::try_from(u32::from_be_bytes(len_buf)).map_err(|_| ProtoError::FrameTooLarge {
            len: usize::MAX,
            max: MAX_FRAME_BYTES,
        })?;

    if len == 0 {
        return Err(ProtoError::EmptyFrame);
    }
    if len > MAX_FRAME_BYTES {
        return Err(ProtoError::FrameTooLarge {
            len,
            max: MAX_FRAME_BYTES,
        });
    }

    // Allocation happens strictly after validating bounds above.
    let mut buf = vec![0u8; len];
    match reader.read_exact(&mut buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(ProtoError::TruncatedFrame);
        }
        Err(e) => return Err(ProtoError::Io(e)),
    }

    let (msg, remainder): (WireMessage, &[u8]) =
        postcard::take_from_bytes(&buf).map_err(|e| ProtoError::Decode(e.to_string()))?;
    if !remainder.is_empty() {
        return Err(ProtoError::Decode(format!(
            "unexpected trailing {} byte(s) in wire frame",
            remainder.len()
        )));
    }
    msg.validate()?;
    Ok(msg)
}

/// Reads a single frame, failing with [`ProtoError::Timeout`] if `timeout` elapses first.
pub async fn read_frame_with_timeout<R: AsyncRead + Unpin>(
    reader: &mut R,
    timeout: Duration,
) -> Result<WireMessage, ProtoError> {
    tokio::time::timeout(timeout, read_frame(reader))
        .await
        .map_err(|_| ProtoError::Timeout)?
}
