#![no_main]

use std::path::Path;

use arc_safety::ArcIgnore;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let (rules_part, path_part) = match text.split_once("\0\0") {
        Some((r, p)) => (r, p),
        None => (text.as_ref(), "src/nested/file.rs"),
    };
    let rules = ArcIgnore::parse(rules_part);
    let candidate = Path::new(path_part);
    let _ = rules.is_ignored(candidate, false);
    let _ = rules.is_ignored(candidate, true);
});
