# ADR 0006: OS Notifications & macOS Notifier Helper (Decision D4)

- **Status:** Accepted (Phase 4)
- **Date:** 2026-12-04
- **Related:** `docs/ARC-PLAN.md` §6.2–§6.3, §15 (D4), `H03`–`H07`, `H10`–`H11`, `H17`–`H18`

## Context

Arc alerts users on incoming transfer offers across Linux, Windows, and macOS while avoiding UI freeze and preventing accidental file acceptance (`H07`) when notification buttons are unsupported.

## Decision

1. **Linux XDG (`notify-rust 4.19`)**:
   - Use pure-Rust `notify-rust` with `default-features = false, features = ["z-with-tokio"]` (avoiding C `libdbus` bindings).
   - Probe server capabilities (`actions`) before rendering Accept/Decline actions; fall back cleanly to click-to-open + terminal bell / OSC 9 when D-Bus is absent or headless (`H03`–`H06`).
2. **Windows Toast Adapter**:
   - Integrate non-blocking Windows desktop notification support keyed on the AUMID installed by `arc daemon install` (`arc-share.arcd`).
   - When Windows Focus Assist / notification permissions suppress delivery (`H04`–`H05`), record the suppressed result and keep the offer pending in daemon storage + TUI/CLI inbox.
3. **macOS (`Arc Notifier.app`)**:
   - Package a minimal signed helper bundle `Arc Notifier.app` inside `@arc-share/arcd-darwin-*` during the cross-OS packaging phase (Phase 5) so macOS notification buttons operate cleanly under UserNotifications.
   - Until signed bundle context is present (e.g., dev builds), fall back to plain notification / terminal alert whose click opens `arc offers ls` details.
4. **Safety & Escaping Invariants**:
   - **Rule `H07`**: Clicking a non-button banner emits `NotificationAction::OpenDetails` and **never** `Accept`.
   - **Rules `H10`–`H11`**: All remote-supplied display names, file previews, notes, and decline reasons pass through `arc_safety::sanitize_display` before any desktop notification, terminal bell fallback, or push payload.
   - **Rule `H18`**: Opt-in push webhooks/ntfy strip filenames and notes unless `include_filenames = true` is explicitly configured.
