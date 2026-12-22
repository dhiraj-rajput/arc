#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use arc_safety::{sanitize_display, sanitize_json_text};
use proptest::prelude::*;
use unicode_width::UnicodeWidthStr;

#[test]
fn h10_ansi_csi_osc_and_c0_c1_controls_stripped() {
    // CSI color & screen clear
    assert_eq!(
        sanitize_display("\x1b[31mred\x1b[2J\x1b[0m.txt", 64),
        "red.txt"
    );
    // OSC hyperlink / title with BEL and ST
    assert_eq!(
        sanitize_display("\x1b]0;pwned\x07safe\x1b]8;;http://evil\x1b\\link.txt", 64),
        "safelink.txt"
    );
    // C1 CSI and OSC
    assert_eq!(
        sanitize_display("\u{9b}31mwarn\u{9b}0m\u{9d}0;title\u{9c}.log", 64),
        "warn.log"
    );
    // C0 controls, DEL, 2-byte ESC reset
    assert_eq!(
        sanitize_display("a\x00b\nc\rd\te\x7ff\x1bc.txt", 64),
        "abcdef.txt"
    );
    // JSON text uses the same sanitization
    assert_eq!(
        sanitize_json_text("\x1b[31mevil\x1b[0m\nname", 64),
        "evilname"
    );
}

#[test]
fn h11_bidi_controls_visibly_escaped() {
    let malicious = "invoice_\u{202E}gpj.exe";
    let safe = sanitize_display(malicious, 64);
    assert_eq!(safe, "invoice_[U+202E]gpj.exe");
    assert!(!safe.contains('\u{202E}'));

    let all_bidi = "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}";
    let escaped = sanitize_display(all_bidi, 256);
    assert_eq!(
        escaped,
        "[U+202A][U+202B][U+202C][U+202D][U+202E][U+2066][U+2067][U+2068][U+2069]"
    );
}

#[test]
fn display_width_truncation_uses_unicode_width_and_ellipsis() {
    assert_eq!(sanitize_display("abcdef", 0), "");
    assert_eq!(sanitize_display("abcdef", 1), "…");
    assert_eq!(sanitize_display("abcdef", 4), "abc…");
    assert_eq!(sanitize_display("abcdef", 6), "abcdef");

    // Full-width CJK (width 2 each)
    assert_eq!(sanitize_display("你好世界", 5), "你好…");
    assert_eq!(sanitize_display("你好世界", 4), "你…");
    assert_eq!(sanitize_display("你好", 4), "你好");

    // 1 MiB malicious input bounded cleanly
    let huge = "\x1b[31m".repeat(100_000) + &"x".repeat(1_000_000);
    let truncated = sanitize_display(&huge, 20);
    assert_eq!(truncated, "xxxxxxxxxxxxxxxxxxx…");
}

#[test]
fn zero_width_character_dos_is_byte_capped() {
    let zwsp_flood = "\u{200B}".repeat(100_000);
    let out = sanitize_display(&zwsp_flood, 20);
    assert!(
        out.len() <= 256,
        "zero-width flood exceeded byte cap: {}",
        out.len()
    );
    assert!(UnicodeWidthStr::width(out.as_str()) <= 20);

    let combining_flood = format!("a{}", "\u{0301}".repeat(100_000));
    let out2 = sanitize_display(&combining_flood, 20);
    assert!(
        out2.len() <= 256,
        "combining flood exceeded byte cap: {}",
        out2.len()
    );
    assert!(UnicodeWidthStr::width(out2.as_str()) <= 20);
}

fn contains_forbidden_codepoints(s: &str) -> bool {
    s.chars().any(|ch| {
        matches!(
            ch,
            '\x00'..='\x1f'
                | '\x7f'
                | '\u{80}'..='\u{9f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
        )
    })
}

proptest! {
    #[test]
    fn h10_h11_no_raw_esc_controls_or_bidi_survive(
        input in ".*",
        max_width in 0usize..=128
    ) {
        let out_disp = sanitize_display(&input, max_width);
        let out_json = sanitize_json_text(&input, max_width);

        prop_assert!(!out_disp.contains('\x1b'));
        prop_assert!(!out_json.contains('\x1b'));
        prop_assert!(!contains_forbidden_codepoints(&out_disp));
        prop_assert!(!contains_forbidden_codepoints(&out_json));
        prop_assert!(UnicodeWidthStr::width(out_disp.as_str()) <= max_width);
        prop_assert!(UnicodeWidthStr::width(out_json.as_str()) <= max_width);
    }

    #[test]
    fn h10_h11_injected_sequences_never_leak_raw_controls(
        prefix in "[a-zA-Z0-9 ]{0,16}",
        csi_param in "[0-9;]{0,8}",
        bidi in prop_oneof![
            Just('\u{202a}'),
            Just('\u{202b}'),
            Just('\u{202c}'),
            Just('\u{202d}'),
            Just('\u{202e}'),
            Just('\u{2066}'),
            Just('\u{2067}'),
            Just('\u{2068}'),
            Just('\u{2069}'),
        ],
        suffix in "[a-zA-Z0-9.]{0,16}",
        max_width in 0usize..=64
    ) {
        let crafted = format!("{prefix}\x1b[{csi_param}m{bidi}{suffix}\x1b]0;evil\x07");
        let out = sanitize_display(&crafted, max_width);
        prop_assert!(!out.contains('\x1b'));
        prop_assert!(!contains_forbidden_codepoints(&out));
        prop_assert!(UnicodeWidthStr::width(out.as_str()) <= max_width);
    }
}
