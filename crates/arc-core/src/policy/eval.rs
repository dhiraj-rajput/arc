//! Deterministic 6-step offer policy evaluation (§6.4, ADR 0008).

use super::{PolicyDecision, PolicyEvalInput, UnknownRateLimiter};

/// Evaluates an incoming offer using the exact 6-step precedence in §6.4 / ADR 0008.
pub fn evaluate_offer_policy(
    input: &PolicyEvalInput<'_>,
    unknown_limiter: &mut UnknownRateLimiter,
) -> PolicyDecision {
    // 1. Blocked or revoked contact/device -> drop silently.
    if input.trust.is_blocked_or_revoked {
        return PolicyDecision::DropSilent;
    }

    // 4a. Check hard offer byte cap early so malicious huge offers fail cleanly before any auto-accept.
    if input.summary.total_bytes > input.config.max_offer_bytes {
        return PolicyDecision::RejectOverCap {
            reason: format!(
                "offer exceeds max allowed bytes ({} > {})",
                input.summary.total_bytes, input.config.max_offer_bytes
            ),
        };
    }

    // 2. Unknown identity: never auto-accept; enforce sliding 3/hour rate limit (H08).
    if !input.trust.is_known {
        if !unknown_limiter.check_and_record(
            input.peer,
            input.now_unix,
            input.config.unknown_per_hour,
        ) {
            return PolicyDecision::RejectRateLimited;
        }
    } else if let Some(rule) = &input.trust.auto_accept {
        // 3. Per-contact AutoAccept rule: over size cap falls back to Ask/PendingNotify (H12).
        let under_size_cap = rule.max_bytes == 0 || input.summary.total_bytes <= rule.max_bytes;
        let ext_ok = extensions_allowed(
            &input.summary.top_names,
            input.summary.file_count,
            &rule.allowed_extensions,
        );
        if under_size_cap && ext_ok {
            let headroom = input.summary.total_bytes.checked_div(20).unwrap_or(0);
            let required = input.summary.total_bytes.saturating_add(headroom);
            if input.available_dest_bytes < required {
                return PolicyDecision::AutoAcceptInsufficientSpace {
                    required,
                    available: input.available_dest_bytes,
                };
            }
            return PolicyDecision::AutoAccept {
                dest_dir: rule.dest_dir.clone(),
                fully_trusted: input.trust.fully_trusted,
            };
        }
    }

    // 4b. Global pending and per-peer caps (§6.4).
    if input.pending_total >= input.config.max_pending {
        return PolicyDecision::RejectOverCap {
            reason: "pending inbox queue is full".to_owned(),
        };
    }
    if input.pending_from_peer >= input.config.max_per_peer {
        return PolicyDecision::RejectOverCap {
            reason: "per-peer pending offer cap reached".to_owned(),
        };
    }

    // 5. Quiet hours -> queue silently without alert sound/popup (H16).
    if input
        .config
        .quiet_hours
        .is_some_and(|qh| qh.contains(input.hour_utc))
    {
        return PolicyDecision::QueueSilent;
    }

    // 6. Default: queue pending and notify across channels.
    PolicyDecision::PendingNotify
}

/// An allow-list can only vouch for an offer whose preview names every file.
fn extensions_allowed(top_names: &[String], file_count: u64, allowed: &[String]) -> bool {
    if allowed.is_empty() {
        return true;
    }
    if u64::try_from(top_names.len()).unwrap_or(0) < file_count {
        return false;
    }
    top_names.iter().all(|name| {
        let Some((_, ext)) = name.rsplit_once('.') else {
            return false;
        };
        allowed.iter().any(|a| a.eq_ignore_ascii_case(ext))
    })
}
