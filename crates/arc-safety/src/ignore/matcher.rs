//! Path-segment and glob matcher for parsed `.arcignore` rules.

use super::IgnoreMatch;
use super::parser::{GlobToken, IgnoreRule, SegmentPattern};

pub(super) fn evaluate_rules(
    rules: &[IgnoreRule],
    segments: &[String],
    is_dir: bool,
) -> IgnoreMatch {
    let mut outcome = IgnoreMatch::NoMatch;
    for rule in rules {
        if rule_matches(rule, segments, is_dir) {
            outcome = if rule.negated {
                IgnoreMatch::Negated
            } else {
                IgnoreMatch::Ignored
            };
        }
    }
    outcome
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
        match pattern {
            SegmentPattern::DoubleStar => !path_segs.is_empty(),
            SegmentPattern::Glob(tokens) => path_segs
                .last()
                .is_some_and(|basename| glob_match(tokens, basename)),
        }
    } else {
        match_path_segments(&rule.segments, path_segs)
    }
}

fn match_path_segments(rule_segs: &[SegmentPattern], target_segs: &[String]) -> bool {
    if rule_segs.len() > 1
        && rule_segs
            .last()
            .is_some_and(|s| matches!(s, SegmentPattern::DoubleStar))
    {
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

fn match_segments_exact(rule_segs: &[SegmentPattern], target_segs: &[String]) -> bool {
    let mut p_idx = 0usize;
    let mut t_idx = 0usize;
    let mut star_p: Option<usize> = None;
    let mut star_t = 0usize;

    while t_idx < target_segs.len() {
        let p_cur = rule_segs.get(p_idx);
        if matches!(p_cur, Some(SegmentPattern::DoubleStar)) {
            star_p = Some(p_idx);
            star_t = t_idx;
            p_idx = p_idx.saturating_add(1);
            continue;
        }
        if let (Some(SegmentPattern::Glob(tokens)), Some(seg)) = (p_cur, target_segs.get(t_idx))
            && glob_match(tokens, seg)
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

    while matches!(rule_segs.get(p_idx), Some(SegmentPattern::DoubleStar)) {
        p_idx = p_idx.saturating_add(1);
    }

    p_idx == rule_segs.len()
}

fn glob_match(tokens: &[GlobToken], candidate: &str) -> bool {
    let input_chars: Vec<char> = candidate.chars().collect();

    let mut p_idx = 0usize;
    let mut t_idx = 0usize;
    let mut star_p: Option<usize> = None;
    let mut star_t = 0usize;

    while t_idx < input_chars.len() {
        let p_tok = tokens.get(p_idx).copied();
        let t_ch = input_chars.get(t_idx).copied();
        if p_tok == Some(GlobToken::Star) {
            star_p = Some(p_idx);
            star_t = t_idx;
            p_idx = p_idx.saturating_add(1);
            continue;
        }
        let single_match = match (p_tok, t_ch) {
            (Some(GlobToken::Question), Some(_)) => true,
            (Some(GlobToken::Literal(expected)), Some(actual)) => expected == actual,
            _ => false,
        };
        if single_match {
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

    while tokens.get(p_idx) == Some(&GlobToken::Star) {
        p_idx = p_idx.saturating_add(1);
    }

    p_idx == tokens.len()
}
