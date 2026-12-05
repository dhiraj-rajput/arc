//! Bounded newline-delimited JSON-RPC framing, 3-strike malformed JSON handling, and handshake checks.

use serde::Serialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::error::IpcError;
use crate::schema::{
    Handshake, HandshakeParams, IPC_PROTOCOL_VERSION, JSONRPC_VERSION, JsonRpcErrorResponse,
    JsonRpcId, JsonRpcRequest, RPC_INVALID_REQUEST, RPC_PARSE_ERROR,
};

/// Maximum newline-delimited JSON-RPC message length in bytes (1 MiB, matching `ipc-client.ts`).
pub const MAX_IPC_LINE_BYTES: usize = 1_048_576;

/// Number of malformed JSON-RPC lines allowed before closing the local IPC connection (`I04`).
pub const MAX_MALFORMED_JSON_STRIKES: usize = 3;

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

/// Result of reading and validating one NDJSON frame from a client connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncomingFrame {
    /// Valid JSON-RPC 2.0 request.
    Request(JsonRpcRequest<serde_json::Value>),
    /// Malformed JSON or invalid envelope below the disconnect threshold; caller should send `reply` and keep reading.
    MalformedStrike {
        /// JSON-RPC error response to return to the peer.
        reply: JsonRpcErrorResponse,
        /// Current strike count (`< MAX_MALFORMED_JSON_STRIKES`).
        strikes: usize,
    },
    /// Malformed JSON or invalid envelope that reached [`MAX_MALFORMED_JSON_STRIKES`]; caller should send `reply` and close.
    FatalMalformed {
        /// Final JSON-RPC error response before closing.
        reply: JsonRpcErrorResponse,
        /// Strike count (`>= MAX_MALFORMED_JSON_STRIKES`).
        strikes: usize,
    },
}

/// Stateful bounded NDJSON reader enforcing `I04` (3-strike disconnect) and `I05` (1 MiB line cap).
#[derive(Debug)]
pub struct IpcLineReader<R> {
    reader: BufReader<R>,
    max_line_bytes: usize,
    max_strikes: usize,
    malformed_strikes: usize,
}

impl<R: tokio::io::AsyncRead + Unpin> IpcLineReader<R> {
    /// Creates a new reader with [`MAX_IPC_LINE_BYTES`] and [`MAX_MALFORMED_JSON_STRIKES`].
    #[must_use]
    pub fn new(inner: R) -> Self {
        Self::with_limits(inner, MAX_IPC_LINE_BYTES, MAX_MALFORMED_JSON_STRIKES)
    }

    /// Creates a new reader with custom line size and malformed-strike limits.
    #[must_use]
    pub fn with_limits(inner: R, max_line_bytes: usize, max_strikes: usize) -> Self {
        Self {
            reader: BufReader::new(inner),
            max_line_bytes,
            max_strikes: max_strikes.max(1),
            malformed_strikes: 0,
        }
    }

    /// Returns the number of consecutive/total malformed JSON-RPC lines observed so far.
    #[must_use]
    pub const fn malformed_strikes(&self) -> usize {
        self.malformed_strikes
    }

    /// Reads the next non-empty NDJSON line and parses it as a JSON-RPC 2.0 request.
    ///
    /// Returns `Ok(None)` on clean EOF or if the strike limit was already exceeded.
    pub async fn next_frame(&mut self) -> Result<Option<IncomingFrame>, IpcError> {
        if self.malformed_strikes >= self.max_strikes {
            return Err(IpcError::TooManyMalformedLines {
                strikes: self.malformed_strikes,
            });
        }

        loop {
            let Some(line) = read_bounded_line(&mut self.reader, self.max_line_bytes).await? else {
                return Ok(None);
            };
            if line.is_empty() {
                continue;
            }

            let parsed: serde_json::Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                Err(err) => {
                    return Ok(Some(self.record_strike(
                        None,
                        RPC_PARSE_ERROR,
                        format!("Parse error: {err}"),
                    )));
                }
            };

            let maybe_id = parsed
                .get("id")
                .and_then(|v| serde_json::from_value::<JsonRpcId>(v.clone()).ok());

            let valid_version =
                parsed.get("jsonrpc").and_then(|v| v.as_str()) == Some(JSONRPC_VERSION);
            if !valid_version {
                return Ok(Some(self.record_strike(
                    maybe_id,
                    RPC_INVALID_REQUEST,
                    "Invalid JSON-RPC 2.0 envelope".to_owned(),
                )));
            }

            match serde_json::from_value::<JsonRpcRequest<serde_json::Value>>(parsed) {
                Ok(req) if !req.method.is_empty() => return Ok(Some(IncomingFrame::Request(req))),
                Ok(req) => {
                    return Ok(Some(self.record_strike(
                        Some(req.id),
                        RPC_INVALID_REQUEST,
                        "Empty JSON-RPC method".to_owned(),
                    )));
                }
                Err(err) => {
                    return Ok(Some(self.record_strike(
                        maybe_id,
                        RPC_INVALID_REQUEST,
                        format!("Invalid Request: {err}"),
                    )));
                }
            }
        }
    }

    fn record_strike(
        &mut self,
        id: Option<JsonRpcId>,
        code: i32,
        message: String,
    ) -> IncomingFrame {
        self.malformed_strikes = self.malformed_strikes.saturating_add(1);
        let strikes = self.malformed_strikes;
        let reply = JsonRpcErrorResponse::new(id, code, message, None);
        if strikes >= self.max_strikes {
            IncomingFrame::FatalMalformed { reply, strikes }
        } else {
            IncomingFrame::MalformedStrike { reply, strikes }
        }
    }
}

/// Validates a client [`HandshakeParams`] against `daemon_version` and [`IPC_PROTOCOL_VERSION`] (`I03`).
pub fn check_handshake(
    params: &HandshakeParams,
    daemon_version: &str,
    capabilities: Vec<String>,
) -> Result<Handshake, IpcError> {
    if params.protocol_version != IPC_PROTOCOL_VERSION
        || !versions_compatible(&params.client_version, daemon_version)
    {
        return Err(IpcError::VersionMismatch {
            client_version: params.client_version.clone(),
            daemon_version: daemon_version.to_owned(),
            client_protocol: params.protocol_version,
            daemon_protocol: IPC_PROTOCOL_VERSION,
        });
    }

    Ok(Handshake {
        daemon_version: daemon_version.to_owned(),
        protocol_version: IPC_PROTOCOL_VERSION,
        capabilities,
    })
}

fn parse_semver_pair(version: &str) -> Option<(u64, u64)> {
    let trimmed = version.trim().strip_prefix('v').unwrap_or(version.trim());
    let mut parts = trimmed.split('.');
    let major_str = parts.next()?;
    let minor_raw = parts.next()?;
    let minor_digits: String = minor_raw.chars().take_while(char::is_ascii_digit).collect();
    if major_str.is_empty() || minor_digits.is_empty() {
        return None;
    }
    let major = major_str.parse::<u64>().ok()?;
    let minor = minor_digits.parse::<u64>().ok()?;
    Some((major, minor))
}

fn versions_compatible(client_version: &str, daemon_version: &str) -> bool {
    match (
        parse_semver_pair(client_version),
        parse_semver_pair(daemon_version),
    ) {
        (Some((c_maj, c_min)), Some((d_maj, d_min))) => {
            if c_maj != d_maj {
                return false;
            }
            if c_maj == 0 && c_min != d_min {
                return false;
            }
            true
        }
        _ => client_version.trim() == daemon_version.trim(),
    }
}
