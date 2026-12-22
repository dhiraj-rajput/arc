//! Gitignore-style `.arcignore` parser and path matcher (`B22`).

mod matcher;
mod parser;

use std::convert::Infallible;
use std::fs;
use std::path::{Component, Path};
use std::str::FromStr;

use crate::error::SafetyError;

use matcher::evaluate_rules;
use parser::{IgnoreRule, parse_rule_line};

/// Tri-state result of evaluating a single `.arcignore` file against one path entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IgnoreMatch {
    /// No rule in this `.arcignore` matched the entry.
    NoMatch,
    /// The last matching rule ignored the entry.
    Ignored,
    /// The last matching rule explicitly negated (`!`) ignoring the entry.
    Negated,
}

/// Parsed `.arcignore` ruleset supporting comments, CRLF, globs (`*`, `**`, `?`),
/// escaped wildcards (`\*`, `\?`), directory-only trailing `/`, and `!` negations (`B22`).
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

    /// Reads and parses a `.arcignore` file from disk, tolerating non-UTF-8 bytes lossily.
    pub fn from_file(path: &Path) -> Result<Self, SafetyError> {
        let bytes = fs::read(path)?;
        let content = String::from_utf8_lossy(&bytes);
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

        let segments = collect_segments(rel_path);
        if segments.is_empty() {
            return false;
        }

        // If any ancestor directory is ignored, descendants inside it are ignored too.
        for prefix_len in 1..segments.len() {
            if let Some(prefix) = segments.get(..prefix_len)
                && evaluate_rules(&self.rules, prefix, true) == IgnoreMatch::Ignored
            {
                return true;
            }
        }

        evaluate_rules(&self.rules, &segments, is_dir) == IgnoreMatch::Ignored
    }

    /// Evaluates only this ruleset against `rel_path` without ancestor short-circuiting,
    /// allowing nested `.arcignore` stacks to let child `!negation` rules override parents.
    pub(crate) fn match_entry(&self, rel_path: &Path, is_dir: bool) -> IgnoreMatch {
        if self.rules.is_empty() {
            return IgnoreMatch::NoMatch;
        }
        let segments = collect_segments(rel_path);
        if segments.is_empty() {
            return IgnoreMatch::NoMatch;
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

fn collect_segments(rel_path: &Path) -> Vec<String> {
    rel_path
        .components()
        .filter_map(|comp| match comp {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}
