# ADR 0008: Offer TTL, Policy Engine & Persistent Outbox Defaults (Decision D12)

- **Status:** Accepted (Phase 4)
- **Date:** 2026-12-04
- **Related:** `docs/ARC-PLAN.md` §5.3, §6.1, §6.4, §15 (D12), `F01`–`F05`, `H01`, `H08`, `H12`–`H16`

## Context

Arc stores zero file data on central servers. When a recipient is offline or behind quiet hours, offers must persist locally with deterministic caps, rate limits, backoff scheduling, and crash-safe recovery.

## Decision

1. **Offer TTL & Persistent Outbox (`H01`)**:
   - Default offer TTL: `86_400` seconds (24 hours), persisted across daemon restarts in `redb` (`OUTBOX_TABLE` and `PENDING_OFFERS_TABLE` in `arc-storage` `SCHEMA_VERSION = 2`).
   - Delivery retry schedule: exponential backoff starting at `1s`, doubling per attempt up to a `300s` cap (`5 min`), with deterministic ±25% PRNG jitter derived from `(offer_id, attempt)` so simulation tests remain reproducible.
2. **Ordered 6-Step Policy Engine (§6.4)**:
   - Evaluate every inbound offer in strict order (first match wins):
     1. Blocked/revoked identity or device → drop silently (`G10`, `F05`).
     2. Unknown identity → never auto-accept; enforce 3 offers/hour rate limit (`H08`).
     3. Per-contact `AutoAccept` rule → verify `total_bytes <= max_bytes` (`H12` overflow falls back to prompt), allowed extensions, and free disk space + 5% headroom (`H13` refuses with reason when nearly full).
     4. Global caps → `max_pending = 20`, `max_per_peer = 5`, `max_offer_bytes = 1 TiB`.
     5. Quiet hours → queue silently without desktop chime (`H16`).
     6. Default → mark `Pending` and dispatch across all enabled notification channels (`F02` first-answer-wins).
3. **Deduplication & Deterministic Races**:
   - Deduplicate inbound offers by `(identity_pub, root_hash)` and suppress repeats within `600s` after decline.
   - Atomic single-winner resolution guarantees concurrent accept/decline/cancel/expiry transitions never fork into conflicting states (`F01`–`F04`).
