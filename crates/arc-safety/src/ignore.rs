//! Gitignore-style `.arcignore` parser and path matcher (`B22`).

use std::convert::Infallible;
use std::fs;
use std::path::{Component, Path};
use std::str::FromStr;

use crate::error::SafetyError;

#[derive(Debug, Clone, PartialEq, Eq)]
struct IgnoreRule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    segments: Vec<String>,
}

/// Parsed `.arcignore` ruleset supporting comments, CRLF, globs (`*`, `**`, `?`),
/// directory-only trailing `/`, and `!` negations (`B22`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArcIgnore {
    rules: Vec<IgnoreRule>,
}

impl ArcIgnore {
    /// Parses `.arcignore` rule text (`\n` or `\r\n` line endings).
    #[must_use]
    pub fn parse(content: &str) -> Self {
        let mut rules = Vec::new();
        for raw_line in content.split('\n') {
            if let Some(rule) = parse_rule_line(raw_line) {
                rules.push(rule);
            }
        }
        Self { rules }
    }

    /// Reads and parses a `.arcignore` file from disk.
    pub fn from_file(path: &Path) -> Result<Self, SafetyError> {
        let content = fs::read_to_string(path)?;
        Ok(Self::parse(&content))
    }

    /// Returns `true` when no active rules were parsed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Evaluates whether `rel_path` (relative to the `.arcignore` directory) should be ignored.
    #[must_use]
    pub fn is_ignored(&self, rel_path: &Path, is_dir: bool) -> bool {
        if self.rules.is_empty() {
            return false;
        }

        let segments: Vec<String> = rel_path
            .components()
            .filter_map(|comp| match comp {
                Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();

        if segments.is_empty() {
            return false;
        }

        // If any ancestor directory is ignored, descendants inside it are ignored too.
        for prefix_len in 1..segments.len() {
            if let Some(prefix) = segments.get(..prefix_len)
                && evaluate_rules(&self.rules, prefix, true)
            {
                return true;
            }
        }

        evaluate_rules(&self.rules, &segments, is_dir)
    }
}

impl FromStr for ArcIgnore {
    type Err = Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self::parse(s))
    }
}

fn evaluate_rules(rules: &[IgnoreRule], segments: &[String], is_dir: bool) -> bool {
    let mut ignored = false;
    for rule in rules {
        if rule_matches(rule, segments, is_dir) {
            ignored = !rule.negated;
        }
    }
    ignored
}

fn rule_matches(rule: &IgnoreRule, path_segs: &[String], is_dir: bool) -> bool {
    if rule.dir_only && !is_dir {
        return false;
    }

    if rule.anchored {
        match_path_segments(&rule.segments, path_segs)
    } else if rule.segments.len() == 1 {
        let Some(pattern) = rule.segments.first() else {
            return false;
        };
        if pattern == "**" {
            return !path_segs.is_empty();
        }
        path_segs
            .last()
            .is_some_and(|basename| glob_match(pattern, basename))
    } else {
        match_path_segments(&rule.segments, path_segs)
    }
}

fn parse_rule_line(raw_line: &str) -> Option<IgnoreRule> {
    let line = trim_trailing_unescaped_spaces(raw_line.trim_end_matches('\r'));
    if line.is_empty() || line.starts_with('#') {
        return None;
    }

    let (negated, after_neg) = if let Some(rest) = line.strip_prefix('!') {
        (true, rest)
    } else if let Some(rest) = line.strip_prefix("\\!") {
        (false, rest)
    } else if let Some(rest) = line.strip_prefix("\\#") {
        (false, rest)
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

    let segments: Vec<String> = pat_body
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(unescape_backslashes)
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
        if backslashes % 2 == 1 {
            break;
        }
        end = end.saturating_sub(1);
    }
    line.get(..end).unwrap_or("").to_owned()
}

fn unescape_backslashes(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    let mut chars = segment.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn match_path_segments(rule_segs: &[String], target_segs: &[String]) -> bool {
    if rule_segs.len() > 1 && rule_segs.last().is_some_and(|s| s == "**") {
        // `prefix/**` matches descendants of `prefix`, requiring at least one trailing segment.
        let prefix_pat = &rule_segs[..rule_segs.len().saturating_sub(1)];
        return (1..target_segs.len()).any(|split| {
            target_segs
                .get(..split)
                .is_some_and(|head| match_segments_exact(prefix_pat, head))
        });
    }
    match_segments_exact(rule_segs, target_segs)
}

fn match_segments_exact(rule_segs: &[String], target_segs: &[String]) -> bool {
    let mut p_idx = 0usize;
    let mut t_idx = 0usize;
    let mut star_p: Option<usize> = None;
    let mut star_t = 0usize;

    while t_idx < target_segs.len() {
        let p_cur = rule_segs.get(p_idx);
        if p_cur.is_some_and(|p| p == "**") {
            star_p = Some(p_idx);
            star_t = t_idx;
            p_idx = p_idx.saturating_add(1);
            continue;
        }
        if let (Some(pat), Some(seg)) = (p_cur, target_segs.get(t_idx))
            && glob_match(pat, seg)
        {
            p_idx = p_idx.saturating_add(1);
            t_idx = t_idx.saturating_add(1);
            continue;
        }
        if let Some(sp) = star_p {
            star_t = star_t.saturating_add(1);
            t_idx = star_t;
            p_idx = sp.saturating_add(1);
        } else {
            return false;
        }
    }

    while rule_segs.get(p_idx).is_some_and(|p| p == "**") {
        p_idx = p_idx.saturating_add(1);
    }

    p_idx == rule_segs.len()
}

fn glob_match(pattern: &str, candidate: &str) -> bool {
    let pat_chars: Vec<char> = pattern.chars().collect();
    let input_chars: Vec<char> = candidate.chars().collect();

    let mut p_idx = 0usize;
    let mut t_idx = 0usize;
    let mut star_p: Option<usize> = None;
    let mut star_t = 0usize;

    while t_idx < input_chars.len() {
        let p_ch = pat_chars.get(p_idx).copied();
        let t_ch = input_chars.get(t_idx).copied();
        if p_ch == Some('*') {
            star_p = Some(p_idx);
            star_t = t_idx;
            p_idx = p_idx.saturating_add(1);
            continue;
        }
        if p_ch == Some('?') || (p_ch.is_some() && p_ch == t_ch) {
            p_idx = p_idx.saturating_add(1);
            t_idx = t_idx.saturating_add(1);
            continue;
        }
        if let Some(sp) = star_p {
            star_t = star_t.saturating_add(1);
            t_idx = star_t;
            p_idx = sp.saturating_add(1);
        } else {
            return false;
        }
    }

    while pat_chars.get(p_idx) == Some(&'*') {
        p_idx = p_idx.saturating_add(1);
    }

    p_idx == pat_chars.len()
}
