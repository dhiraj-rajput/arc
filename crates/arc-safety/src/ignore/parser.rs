//! Rule-line parser for `.arcignore` files preserving escaped wildcards.

/// Single token within a parsed glob segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GlobToken {
    /// Unescaped `*` wildcard matching zero or more characters.
    Star,
    /// Unescaped `?` wildcard matching any single character.
    Question,
    /// Literal character (including escaped `\*`, `\?`, `\\`, `\ `).
    Literal(char),
}

/// Parsed path segment inside an ignore rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SegmentPattern {
    /// Unescaped `**` matching zero or more directory levels.
    DoubleStar,
    /// Single-segment glob token sequence.
    Glob(Vec<GlobToken>),
}

/// One parsed `.arcignore` rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct IgnoreRule {
    pub(super) negated: bool,
    pub(super) dir_only: bool,
    pub(super) anchored: bool,
    pub(super) segments: Vec<SegmentPattern>,
}

pub(super) fn parse_rule_line(raw_line: &str) -> Option<IgnoreRule> {
    let line = trim_trailing_unescaped_spaces(raw_line.trim_end_matches('\r'));
    if line.is_empty() || line.starts_with('#') {
        return None;
    }

    let (negated, after_neg) = if let Some(rest) = line.strip_prefix('!') {
        (true, rest)
    } else if line.starts_with("\\!") || line.starts_with("\\#") {
        // Keep the leading backslash so `parse_segment_pattern` unescapes it as a literal.
        (false, line.as_str())
    } else {
        (false, line.as_str())
    };

    let (dir_only, without_trailing_slash) = if let Some(stripped) = after_neg.strip_suffix('/') {
        (true, stripped)
    } else {
        (false, after_neg)
    };

    let trimmed = without_trailing_slash.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }

    let (anchored, pat_body) = if let Some(stripped) = trimmed.strip_prefix('/') {
        (true, stripped.trim_start_matches('/'))
    } else {
        (trimmed.contains('/'), trimmed)
    };

    if pat_body.is_empty() {
        return None;
    }

    let segments: Vec<SegmentPattern> = pat_body
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(parse_segment_pattern)
        .collect();

    if segments.is_empty() {
        return None;
    }

    Some(IgnoreRule {
        negated,
        dir_only,
        anchored,
        segments,
    })
}

fn parse_segment_pattern(raw_segment: &str) -> SegmentPattern {
    if raw_segment == "**" {
        return SegmentPattern::DoubleStar;
    }

    let mut tokens = Vec::with_capacity(raw_segment.len());
    let mut chars = raw_segment.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(next) = chars.next() {
                    tokens.push(GlobToken::Literal(next));
                }
            }
            '*' => tokens.push(GlobToken::Star),
            '?' => tokens.push(GlobToken::Question),
            other => tokens.push(GlobToken::Literal(other)),
        }
    }
    SegmentPattern::Glob(tokens)
}

fn trim_trailing_unescaped_spaces(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes.get(end.saturating_sub(1)) == Some(&b' ') {
        let mut backslashes = 0usize;
        let mut idx = end.saturating_sub(1);
        while idx > 0 && bytes.get(idx.saturating_sub(1)) == Some(&b'\\') {
            backslashes = backslashes.saturating_add(1);
            idx = idx.saturating_sub(1);
        }
        if !backslashes.is_multiple_of(2) {
            break;
        }
        end = end.saturating_sub(1);
    }
    line.get(..end).unwrap_or("").to_owned()
}
