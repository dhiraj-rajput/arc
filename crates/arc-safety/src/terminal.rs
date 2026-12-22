//! Terminal and JSON text sanitization against control/ANSI/bidi injection (§13.3).

use std::fmt::Write as _;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Sanitizes untrusted remote text for safe terminal display.
///
/// - Strips ANSI ESC/CSI/OSC/DCS/SOS/PM/APC sequences cleanly.
/// - Strips remaining C0 (`\x00-\x1f`), DEL (`\x7f`), and C1 (`\u{80}-\u{9f}`) control chars.
/// - Visibly escapes Unicode bidi controls (`U+202A..=U+202E`, `U+2066..=U+2069`) as `[U+XXXX]`.
/// - Truncates by Unicode display width (`unicode-width`) and a hard byte cap to prevent
///   zero-width character denial-of-service, appending `…` if truncated.
#[must_use]
pub fn sanitize_display(input: &str, max_width: usize) -> String {
    sanitize_text_inner(input, max_width)
}

/// Sanitizes untrusted remote text for safe inclusion in `--json` text fields.
///
/// Applies the same control/ANSI stripping, visible bidi escaping, and display-width
/// truncation as [`sanitize_display`] so JSON consumers never receive raw terminal escapes.
#[must_use]
pub fn sanitize_json_text(input: &str, max_width: usize) -> String {
    sanitize_text_inner(input, max_width)
}

fn sanitize_text_inner(input: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }

    // Hard byte cap prevents zero-width/combining-character DoS where display width stays 0.
    let hard_byte_cap = max_width.saturating_mul(4).max(256);
    let early_width_check_bytes = max_width.saturating_mul(4).saturating_add(16);
    let mut cleaned = String::with_capacity(input.len().min(hard_byte_cap));
    let mut rest = input;
    let mut hit_byte_cap = false;

    while let Some(ch) = rest.chars().next() {
        if ch == '\x1b' {
            rest = strip_esc_sequence(&rest[1..]);
            continue;
        }
        if is_c1_csi(ch) {
            rest = strip_csi_body(&rest[ch.len_utf8()..]);
            continue;
        }
        if is_c1_string_introducer(ch) {
            let after = &rest[ch.len_utf8()..];
            rest = strip_string_terminated_sequence(after, ch == '\u{9d}').unwrap_or(after);
            continue;
        }
        if is_bidi_control(ch) {
            // `[U+XXXX]` is 8 ASCII bytes (or up to 10 for >4-hex codepoints).
            if cleaned.len().saturating_add(8) > hard_byte_cap {
                hit_byte_cap = true;
                break;
            }
            let _ = write!(&mut cleaned, "[U+{:04X}]", u32::from(ch));
        } else if !is_control_char(ch) {
            if cleaned.len().saturating_add(ch.len_utf8()) > hard_byte_cap {
                hit_byte_cap = true;
                break;
            }
            cleaned.push(ch);
        }

        rest = &rest[ch.len_utf8()..];

        if cleaned.len() >= early_width_check_bytes
            && UnicodeWidthStr::width(cleaned.as_str()) > max_width
        {
            break;
        }
    }

    truncate_to_limits(cleaned, max_width, hard_byte_cap, hit_byte_cap)
}

fn truncate_to_limits(
    cleaned: String,
    max_width: usize,
    hard_byte_cap: usize,
    hit_byte_cap: bool,
) -> String {
    if !hit_byte_cap
        && cleaned.len() <= hard_byte_cap
        && UnicodeWidthStr::width(cleaned.as_str()) <= max_width
    {
        return cleaned;
    }

    let budget = max_width.saturating_sub(1);
    let ellipsis_bytes = '…'.len_utf8();
    let byte_budget = hard_byte_cap.saturating_sub(ellipsis_bytes);
    let mut used = 0usize;
    let mut out = String::with_capacity(max_width.min(cleaned.len()).saturating_add(4));

    for ch in cleaned.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used.saturating_add(cw) > budget {
            break;
        }
        if out.len().saturating_add(ch.len_utf8()) > byte_budget {
            break;
        }
        out.push(ch);
        used = used.saturating_add(cw);
    }

    // Guard against multi-codepoint sequences (e.g. ZWJ/VS16) whose combined width
    // exceeds the sum of individual codepoint widths.
    out.push('…');
    while UnicodeWidthStr::width(out.as_str()) > max_width || out.len() > hard_byte_cap {
        out.pop();
        if out.pop().is_none() {
            out.push('…');
            break;
        }
        out.push('…');
    }
    if UnicodeWidthStr::width(out.as_str()) > max_width || out.len() > hard_byte_cap {
        out.clear();
    }
    out
}

fn strip_esc_sequence(after_esc: &str) -> &str {
    let Some(next) = after_esc.as_bytes().first().copied() else {
        return after_esc;
    };

    match next {
        // CSI: ESC [
        b'[' => strip_csi_body(&after_esc[1..]),
        // OSC: ESC ] (terminated by BEL, ST = ESC \, or C1 ST)
        b']' => {
            let body = &after_esc[1..];
            strip_string_terminated_sequence(body, true).unwrap_or(body)
        }
        // DCS (P), SOS (X), PM (^), APC (_)
        b'P' | b'X' | b'^' | b'_' => {
            let body = &after_esc[1..];
            strip_string_terminated_sequence(body, false).unwrap_or(body)
        }
        // nF escape sequences: intermediate bytes 0x20..=0x2f followed by 0x30..=0x7e
        0x20..=0x2f => {
            let mut idx = 1usize;
            let bytes = after_esc.as_bytes();
            while let Some(&b) = bytes.get(idx) {
                if (0x20..=0x2f).contains(&b) {
                    idx = idx.saturating_add(1);
                } else {
                    if (0x30..=0x7e).contains(&b) {
                        idx = idx.saturating_add(1);
                    }
                    break;
                }
            }
            after_esc.get(idx..).unwrap_or("")
        }
        // Standard 2-byte ESC sequence (e.g. ESC c, ESC M, ESC 7)
        0x30..=0x7e => &after_esc[1..],
        // Unknown / ESC followed by control or non-ASCII: strip just ESC.
        _ => after_esc,
    }
}

fn strip_csi_body(body: &str) -> &str {
    let bytes = body.as_bytes();
    let mut idx = 0usize;
    while let Some(&b) = bytes.get(idx) {
        if (0x20..=0x3f).contains(&b) {
            idx = idx.saturating_add(1);
        } else {
            if (0x40..=0x7e).contains(&b) {
                idx = idx.saturating_add(1);
            }
            break;
        }
    }
    body.get(idx..).unwrap_or("")
}

/// Strips a string-terminated control sequence (OSC/DCS/SOS/PM/APC) if a terminator
/// (`BEL` for OSC, `ESC \`, or `U+009C`) is present. Returns `None` if unterminated so
/// only the introducer is stripped instead of swallowing the rest of the string.
fn strip_string_terminated_sequence(body: &str, allow_bel: bool) -> Option<&str> {
    for (idx, ch) in body.char_indices() {
        if allow_bel && ch == '\x07' {
            return Some(&body[idx.saturating_add(1)..]);
        }
        if ch == '\u{9c}' {
            return Some(&body[idx.saturating_add(ch.len_utf8())..]);
        }
        if ch == '\x1b' {
            let after = &body[idx.saturating_add(1)..];
            if let Some(stripped) = after.strip_prefix('\\') {
                return Some(stripped);
            }
        }
    }
    None
}

const fn is_c1_csi(ch: char) -> bool {
    ch == '\u{9b}'
}

const fn is_c1_string_introducer(ch: char) -> bool {
    matches!(ch, '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}')
}

const fn is_bidi_control(ch: char) -> bool {
    matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

const fn is_control_char(ch: char) -> bool {
    matches!(ch, '\x00'..='\x1f' | '\x7f' | '\u{80}'..='\u{9f}')
}
