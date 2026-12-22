#![no_main]

use std::io::Cursor;

use arc_proto::{read_frame, write_frame};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().build() else {
        return;
    };
    rt.block_on(async {
        let mut cursor = Cursor::new(data);
        if let Ok(msg) = read_frame(&mut cursor).await {
            let mut out = Vec::new();
            if write_frame(&mut out, &msg).await.is_ok() {
                let mut re_cursor = Cursor::new(out.as_slice());
                let reparsed = read_frame(&mut re_cursor).await;
                assert_eq!(reparsed.ok(), Some(msg));
            }
        }
    });
});
