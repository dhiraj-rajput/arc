//! Stateful NDJSON JSON-RPC 2.0 frame reader with 3-strike malformed JSON handling (`I04`).

use tokio::io::BufReader;

use crate::error::IpcError;
use crate::framing::line::{MAX_IPC_LINE_BYTES, read_bounded_line};
use crate::schema::{
    JSONRPC_VERSION, JsonRpcErrorResponse, JsonRpcId, JsonRpcNotification, JsonRpcRequest,
    RPC_INVALID_REQUEST, RPC_PARSE_ERROR,
};

/// Number of consecutive malformed JSON-RPC lines allowed before closing the local IPC connection (`I04`).
pub const MAX_MALFORMED_JSON_STRIKES: usize = 3;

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

    /// Returns the number of consecutive malformed JSON-RPC lines observed since the last valid frame.
    #[must_use]
    pub const fn malformed_strikes(&self) -> usize {
        self.malformed_strikes
    }

    /// Reads the next non-empty NDJSON line and parses it as a JSON-RPC 2.0 request.
    ///
    /// Valid JSON-RPC 2.0 notifications (objects without an `"id"` field, per §4.1) are accepted
    /// silently without incrementing malformed strikes or producing a reply.
    ///
    /// Returns `Ok(None)` on clean EOF or `Err(IpcError::TooManyMalformedLines)` if the strike limit was already exceeded.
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

            // Per JSON-RPC 2.0 §4.1, a valid message without `"id"` is a notification:
            // accept cleanly, reset strikes, and send no response.
            if parsed.get("id").is_none() {
                match serde_json::from_value::<JsonRpcNotification<serde_json::Value>>(parsed) {
                    Ok(notif) if !notif.method.is_empty() => {
                        self.malformed_strikes = 0;
                        continue;
                    }
                    Ok(_) => {
                        return Ok(Some(self.record_strike(
                            None,
                            RPC_INVALID_REQUEST,
                            "Empty JSON-RPC method".to_owned(),
                        )));
                    }
                    Err(err) => {
                        return Ok(Some(self.record_strike(
                            None,
                            RPC_INVALID_REQUEST,
                            format!("Invalid Request: {err}"),
                        )));
                    }
                }
            }

            match serde_json::from_value::<JsonRpcRequest<serde_json::Value>>(parsed) {
                Ok(req) if !req.method.is_empty() => {
                    self.malformed_strikes = 0;
                    return Ok(Some(IncomingFrame::Request(req)));
                }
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
