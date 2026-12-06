# Arc status

Last updated: 2026-12-06. The design and roadmap live in [ARC-PLAN.md](ARC-PLAN.md); this file says how much of it works.

A feature counts only when the daemon actually uses it. Passing unit tests on an unused library function do not count.

## Phases

| Phase | State | What works | What is missing before the phase is done |
|---|---|---|---|
| 0 Foundations and spikes | Done | Workspace, lint and supply-chain gates, spike results in `adr/` and `benchmarks/` | |
| 1 Engine, LAN, CLI | Partial | `send`, `get`, `recv`, `verify`, `history`, `doctor`; files, folders and several paths | A 1 GiB transfer between two physical machines on a LAN with no internet |
| 2 Reliable transfer and speed gate | Partial | Verified streaming, no-overwrite publish, drift detection, pause, resume, cancel, free-space check, benchmark harness | Gate G1 is only provisionally passed on loopback ([ADR 0005](adr/0005-gate-g1-data-plane.md)): real hardware and the small-file target are open. Resume state is not persisted (see below). Fuzz and concurrency suites |
| 3 Wide area and relay | Partial | LAN-only, hybrid and forced-relay daemon modes, relay deployment files | Proof between two different networks, including relay-to-direct upgrade; netlab scenarios that run a real workload |
| 4 Identity, offers, notifications | Partial | Pairing with words confirmed on both sides, contacts and trust, offers that survive restarts, offline outbox, `recv` prompts and `--auto` with quarantine, daemon install | Desktop notifications are not wired to offers; Windows notifications report unavailable; macOS helper; service install is untested on macOS and Windows |
| 5 TUI and npm release | Not started | | Everything |
| 6 Waiting Room games | Not started | | |
| 7 Benchmark lab and tuning | Not started | Early `arc-bench` harness | |
| 8 Advanced sharing | Not started | `.arcignore` already applies to sends | |
| 9 Flutter GUI and mobile | Deferred | | |
| 10 Hardening and 1.0 | Not started | | |

## How it was verified

| Check | Environment | Result |
|---|---|---|
| `cargo clippy --workspace --all-targets -D warnings`, and `cargo clippy -p arcd` | Linux (GitHub Codespace) | Clean |
| `cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu` | Cross-compiled on Linux | Clean |
| `cargo nextest run --workspace` | Linux | 152 of 152 pass |
| `cargo deny check` | Linux | Pass |
| biome, `tsc`, knip, vitest | Windows | Clean; 40 of 40 tests pass |
| `scripts/e2e-two-daemons.mjs`: two real daemons driven through the CLI | Linux, one machine, LAN-only mode | 21 of 21 pass, with 256 MiB and with 1 GiB large files |
| Release build of `arcd` | Linux gnu and Windows gnu | Both build |

The end-to-end script covers single files, folders, several paths, name collisions, tamper detection, pairing, offers (accept, cancel, restart, offline delivery), pause and resume, cancel, recovery after `kill -9` of a receiver holding a paused partial download, and shutdown without leftover processes or sockets.

**Not tested yet:**

- Any transfer between two machines or across the internet.
- Running anything on native Windows. The Windows code is compiled and linted only; Rust tests have never executed there.
- The MSVC build that would actually ship, and anything on macOS or ARM.
- That a resumed download re-fetches no verified data (the test checks the final hash only).

## Known limitations

| Area | Limitation |
|---|---|
| Folders | Sending a folder that holds exactly one file drops its empty subfolders |
| Cancel | Cancelling a ticket share does not revoke the ticket |
| Pause | Pausing while a received folder is being published can leave "keep both" duplicates after resume |
| Resume | The daemon never writes resume records. After a daemon restart, run `get` again or accept the restored offer; stored blocks are reused |
| Sending | There is no way to override the refusal to share `/` or the home folder |
| CLI | `--approve` is rejected until it is implemented |
| Network | The transport's connect timeout setting is not applied |
| Windows | Toast notifications report unavailable; the scheduled-task service install has not run on Windows |
| Performance | Two daemons take 9 to 16 s to start for the first time in the end-to-end run, against about 4 s for a restart; the cause is not yet known |

## Built but not wired in

Kept because the roadmap needs them. Either connect them or delete them when their phase is planned.

- Resume records: `upsert_resume`, `PersistThrottle`, chunk bitfield, `verify_existing_chunk` (Phase 2).
- Daemon configuration: `get_config`, `cas_config` (Phase 5 settings).
- Notification actions and push hook in `arc-notify` (Phases 4 and 5).
- Peer path probing: `probe_peer_path`, `peer_path_info` (`doctor --peer`, Phase 3).
- `register_transfer_source`.

## What comes next

1. **Finish verification:** the internet and native Windows runs listed above.
2. **CI/CD** (needs the branch pushed):
   - Fail when `cargo test` changes `generated/ipc.ts`.
   - Run the two-daemon script; lint the shipped build (`cargo clippy -p arcd`).
   - Get the Windows and macOS test jobs green; Windows tests have never run, so expect failures.
   - Check that the coverage job and the package smoke job still match the repository.
   - Build all eight targets, release on tags with npm trusted publishing and provenance, claim the `@arc-share` scope.
3. **Close the Phase 1 to 4 gaps** in the table above, starting with a two-machine LAN and internet test and the Gate G1 hardware run.
4. **Phase 5.** The daemon needs these first: live progress events, a transfer list RPC, an offer manifest RPC, a config RPC, pairing events, contact presence and desktop notifications. Then the Ink TUI, shell completions, `config`, `daemon logs` and history search.
5. Phases 6 to 10 as written in the plan. Phase 9 stays deferred.
