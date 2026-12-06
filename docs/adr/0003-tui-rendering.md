# ADR 0003: TUI Shell and 30 FPS Waiting Room Rendering Technique

> Note: the throwaway code under `spikes/` was removed after these results were recorded; it remains in git history.

- **Status:** Accepted
- **Date:** 2026-12-03
- **Related Decisions:** `docs/ARC-PLAN.md` §7.4, §8.2, §8.3, §15 (D3)

## Context

Arc's terminal UI uses Ink 7 (React 19) for interactive screens (Home, Share, Transfer, Offer details, Contacts, History, Doctor, Settings) and includes an optional 30 FPS **Waiting Room** mini-game canvas (`<= 80×24` cells) with a strict `<= 5%` single-core CPU budget so UI rendering never competes with file transfers or lags over terminals.

Section 8.3 required a Phase 0 spike (`spikes/ink-fps/`) to measure Ink's `<Text>` rendering path vs. an imperative region writer with synchronized output (`\x1b[?2026h` ... `\x1b[?2026l`) before Phase 6.

## Benchmark Results (`spikes/ink-fps/bench.js`)

Measured on `win32` `x64`, Node `v26.14.0`, Ink `7.1.1`, React `19.3.1`, `80×24` truecolor animated canvas, `120` frames at `30` FPS target (`SPIKE_FRAMES=120`), writing to a `MockTtyWritable` stream (`columns: 80, rows: 24, colorDepth: 24`):

| Metric                 | Ink `<Text>` per frame | Imperative Synchronized Diff |
| ---------------------- | ---------------------: | ---------------------------: |
| Wall time (120 frames) |            `7304.6 ms` |                  `5414.4 ms` |
| Median frame JS time   |             `0.964 ms` |                   `2.967 ms` |
| p95 frame JS time      |             `3.174 ms` |                   `7.311 ms` |
| Max frame spike        |           `156.762 ms` |                  `15.644 ms` |
| CPU % of one core      |           **`81.28%`** |                  **`6.65%`** |
| Writes / 120 frames    |                  `339` | `120` (1 atomic write/frame) |
| Total bytes written    |          `3,230,139 B` |                `8,329,722 B` |
| RSS                    |            `185.31 MB` |                  `178.14 MB` |

Note on the benchmark workload: every background sky cell shifted RGB color each frame (worst-case 100% dirty canvas), which inflated `imperativeSynchronizedDiff` bytes written and CPU to `6.65%`. Even under 100% per-frame cell churn, the imperative diff path used **12× less CPU** and had **10× lower worst-case frame spikes** than Ink `<Text>`. In Ink `<Text>`, Yoga layout + ANSI string parsing + React reconciliation consumed `81.28%` of one core and stalled up to `156.76 ms`.

## Decision

1. **Keep Ink 7 + React 19 for TUI chrome and low-frequency screens** (`Home`, `Share`, `Transfer` stats, `Offer`, `Contacts`, `History`, `Doctor`, `Settings`), benefiting from `useWindowSize`, bracketed paste, alternate-screen lifecycle, and declarative layout.
2. **Use an imperative cell-diff region writer with Synchronized Output (`\x1b[?2026h` ... `\x1b[?2026l`) for the Waiting Room game canvas (D3):**
   - Reserve a fixed `<= 80×24` box in the Ink layout and write game cell diffs directly to `stdout` inside BSU/ESU synchronized-output frames, pausing Ink's own re-renders for the canvas region while a game ticks.
   - Add two straightforward optimizations in Phase 6 (`arc-games`) so steady-state CPU sits well below the `5%` target:
     1. Keep background sky/ground palette static per level so only moving sprites (`~20–60` cells/frame instead of `1920`) emit cursor moves.
     2. Batch adjacent dirty cells with run-length SGR state tracking (skip redundant `\x1b[row;colH` and `\x1b[38;2;...m` when color is unchanged).
   - Auto-throttle to `15` FPS when `SSH_CONNECTION` is set, and downgrade cleanly to 256-color / ASCII when `TERM=linux` or `NO_COLOR` is active.

## Consequences

- Game rendering achieves tear-free 30 FPS updates without React reconciliation or Yoga layout overhead.
- Pause/resize/modal transitions simply freeze the game loop and hand control back to Ink without screen corruption.
