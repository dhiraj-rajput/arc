#![no_main]

use std::io::Cursor;

use arc_ipc::{IncomingFrame, IpcLineReader, MAX_MALFORMED_JSON_STRIKES};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().build() else {
        return;
    };
    rt.block_on(async {
        let mut reader = IpcLineReader::with_limits(
            Cursor::new(data),
            64 * 1024,
            MAX_MALFORMED_JSON_STRIKES,
        );
        let mut steps = 0usize;
        while steps < 128 {
            steps += 1;
            match reader.next_frame().await {
                Ok(None) | Err(_) => break,
                Ok(Some(IncomingFrame::FatalMalformed { strikes, .. })) => {
                    assert!(strikes >= MAX_MALFORMED_JSON_STRIKES);
                    break;
                }
                Ok(Some(IncomingFrame::MalformedStrike { strikes, .. })) => {
                    assert!(strikes < MAX_MALFORMED_JSON_STRIKES);
                }
                Ok(Some(IncomingFrame::Request(_))) => {}
            }
        }
    });
});
