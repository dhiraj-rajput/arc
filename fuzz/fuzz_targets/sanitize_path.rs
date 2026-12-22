#![no_main]

use std::path::Component;

use arc_safety::{
    MAX_COMPONENT_BYTES, sanitize_component, sanitize_display, sanitize_json_text,
    sanitize_rel_path,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);

    if let Ok(path) = sanitize_rel_path(&text) {
        for comp in path.components() {
            assert!(
                matches!(comp, Component::Normal(_)),
                "sanitize_rel_path emitted non-normal component: {path:?}"
            );
        }
    }

    let comp = sanitize_component(&text);
    assert!(!comp.is_empty());
    assert!(comp.len() <= MAX_COMPONENT_BYTES);
    assert!(!comp.contains('/') && !comp.contains('\\') && !comp.contains('\0'));

    let disp = sanitize_display(&text, 64);
    assert!(!disp.chars().any(|c| c.is_control()));
    let json_txt = sanitize_json_text(&text, 64);
    assert!(!json_txt.chars().any(|c| c.is_control()));
});
