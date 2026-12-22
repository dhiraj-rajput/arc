//! Bounded newline-delimited JSON-RPC framing, 3-strike malformed JSON handling, and handshake checks.

mod handshake;
mod line;
mod reader;

pub use handshake::check_handshake;
pub use line::{MAX_IPC_LINE_BYTES, read_bounded_line, write_json_line};
pub use reader::{IncomingFrame, IpcLineReader, MAX_MALFORMED_JSON_STRIKES};
