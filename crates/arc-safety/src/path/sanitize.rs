//! Untrusted manifest path sanitization and collision resolution.

use super::{
    Path, PathBuf, SafetyError, UnicodeNormalization, append_byte_escapes, is_windows_illegal_char,
    is_windows_reserved_stem,
};

fn has_drive_prefix(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':')
}

/// Longest component produced by [`sanitize_component`]; leaves room for a ` (n)` suffix.
const MAX_SANITIZED_BYTES: usize = 240;

/// Shortens `name` to `MAX_SANITIZED_BYTES`, keeping a short extension if present.
fn truncate_component(name: String) -> String {
    if name.len() <= MAX_SANITIZED_BYTES {
        return name;
    }
    let ext = name
        .rfind('.')
        .and_then(|dot| name.get(dot..))
        .filter(|ext| ext.len() <= 16)
        .unwrap_or("");
    let mut end = MAX_SANITIZED_BYTES.saturating_sub(ext.len());
    while !name.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    format!("{}{ext}", name.get(..end).unwrap_or(""))
}

/// Escapes any trailing `.` or `' '` characters into `_2E` / `_20`.
fn escape_trailing_dots_and_spaces(s: &mut String) {
    let trimmed_len = s.trim_end_matches(['.', ' ']).len();
    if trimmed_len < s.len() {
        let trailing = s.split_off(trimmed_len);
        for ch in trailing.chars() {
            append_byte_escapes(s, ch);
        }
    }
}

/// Re-escapes trailing dots/spaces exposed by truncation while staying strictly `<= MAX_SANITIZED_BYTES`.
fn sanitize_trailing_within_limit(mut s: String) -> String {
    let trimmed_len = s.trim_end_matches(['.', ' ']).len();
    if trimmed_len == s.len() {
        return s;
    }
    let trailing = s.split_off(trimmed_len);
    let budget = MAX_SANITIZED_BYTES.saturating_sub(s.len());
    let max_escapes = budget.checked_div(3).unwrap_or(0);
    for ch in trailing.chars().take(max_escapes) {
        append_byte_escapes(&mut s, ch);
    }
    if s.is_empty() {
        s.push('_');
    }
    s
}

/// Validates and normalizes an untrusted relative manifest path (`C01`, `B18`).
///
/// Rejects empty strings, NUL bytes, `..` or `.` segments, empty segments, leading `/`,
/// leading `\`, Windows drive prefixes (`C:`, `C:\`), and UNC prefixes (`\\server\x`).
/// Normalizes every component via Unicode NFC.
pub fn sanitize_rel_path(raw: &str) -> Result<PathBuf, SafetyError> {
    if raw.is_empty() {
        return Err(SafetyError::InvalidPath("empty relative path".to_owned()));
    }
    if raw.contains('\0') {
        return Err(SafetyError::InvalidPath(
            "relative path contains NUL byte".to_owned(),
        ));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(SafetyError::PathTraversal(raw.to_owned()));
    }
    if has_drive_prefix(raw) {
        return Err(SafetyError::PathTraversal(raw.to_owned()));
    }

    let mut out = PathBuf::new();
    for seg in raw.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(SafetyError::PathTraversal(raw.to_owned()));
        }
        let normalized: String = seg.nfc().collect();
        if normalized.is_empty() || normalized == "." || normalized == ".." {
            return Err(SafetyError::PathTraversal(raw.to_owned()));
        }
        // A drive prefix in a later segment would make `PathBuf::push` drop the earlier ones.
        if has_drive_prefix(&normalized) {
            out.push(normalized.replacen(':', "_3A", 1));
        } else {
            out.push(normalized);
        }
    }

    if out.as_os_str().is_empty() {
        return Err(SafetyError::InvalidPath("empty relative path".to_owned()));
    }
    Ok(out)
}

/// Deterministically sanitizes a single filename/directory component for cross-OS safety (`C02`, `C03`).
///
/// - Maps Windows-illegal characters (`:`, `?`, `*`, `|`, `<`, `>`, `"`, `/`, `\`, controls) to `_XX` hex escapes.
/// - Escapes trailing `.` and `' '` characters (`_2E` / `_20`) so Windows never strips them silently.
/// - Prefixes Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`,
///   `LPT1`..`LPT9`, bare or with extension, case-insensitive) with `_`.
/// - Truncates AFTER expansion and prefixing so the final component is guaranteed `<= 255` bytes.
#[must_use]
pub fn sanitize_component(name: &str) -> String {
    if name.is_empty() {
        return "_".to_owned();
    }

    let mut escaped = String::with_capacity(name.len());
    for ch in name.chars() {
        if is_windows_illegal_char(ch) {
            append_byte_escapes(&mut escaped, ch);
        } else {
            escaped.push(ch);
        }
    }

    // Escape trailing dots/spaces before truncation so short names preserve full `_2E`/`_20`.
    escape_trailing_dots_and_spaces(&mut escaped);

    if escaped.is_empty() || escaped == "." || escaped == ".." {
        return "_".to_owned();
    }

    // Prefix Windows reserved device stems before truncation so truncation cannot grow past limit.
    let stem = escaped.split('.').next().unwrap_or(&escaped).trim_end();
    if is_windows_reserved_stem(stem) {
        let mut prefixed = String::with_capacity(escaped.len().saturating_add(1));
        prefixed.push('_');
        prefixed.push_str(&escaped);
        escaped = prefixed;
    }

    // Truncate AFTER trailing expansion and reserved-stem prefixing, then re-sanitize any
    // trailing dot or space newly exposed at the cut point.
    if escaped.len() > MAX_SANITIZED_BYTES {
        escaped = truncate_component(escaped);
        escaped = sanitize_trailing_within_limit(escaped);
    }

    if escaped.is_empty() || escaped == "." || escaped == ".." {
        return "_".to_owned();
    }

    escaped
}

/// Resolves destination filename collisions using keep-both numbering (`name (1).ext`, `C04`, `C06`).
#[must_use]
pub fn resolve_collision(existing: impl Fn(&Path) -> bool, rel: &Path) -> PathBuf {
    if !existing(rel) {
        return rel.to_path_buf();
    }

    let parent = rel.parent();
    let stem = rel
        .file_stem()
        .map_or_else(|| "file".to_owned(), |s| s.to_string_lossy().into_owned());
    let ext = rel.extension().map(|e| e.to_string_lossy().into_owned());

    let mut n = 1usize;
    loop {
        let candidate_name = match &ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = match parent {
            Some(p) if !p.as_os_str().is_empty() => p.join(&candidate_name),
            _ => PathBuf::from(&candidate_name),
        };
        if !existing(&candidate) {
            return candidate;
        }
        let Some(next) = n.checked_add(1) else {
            return candidate;
        };
        n = next;
    }
}
