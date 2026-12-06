# Arc status

Last updated: 2026-12-06. The design and roadmap live in [ARC-PLAN.md](ARC-PLAN.md); this file says how much of it works.

A feature counts only when the daemon actually uses it. Passing unit tests on an unused library function do not count.

## Phases

| Phase                              | State       | What works                                                                                                                                                                                                                        | What is missing before the phase is done                                                                                                                                     |
| ---------------------------------- | ----------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 0 Foundations and spikes           | Done        | Workspace, lint and supply-chain gates, spike results in `adr/` and `benchmarks/`                                                                                                                                                 |                                                                                                                                                                              |
| 1 Engine, LAN, CLI                 | Partial     | `send`, `get`, `recv`, `verify`, `history`, `doctor`; files, folders and several paths                                                                                                                                            | A 1 GiB transfer between two physical machines on a LAN with no internet                                                                                                     |
| 2 Reliable transfer and speed gate | Partial     | Verified streaming, no-overwrite publish, drift detection, pause, resume, cancel, free-space check, benchmark harness                                                                                                             | Gate G1 is only provisionally passed on loopback ([ADR 0005](adr/0005-gate-g1-data-plane.md)): real hardware and the small-file target are open. Fuzz and concurrency suites |
| 3 Wide area and relay              | Partial     | LAN-only, hybrid and forced-relay daemon modes, relay deployment files                                                                                                                                                            | A direct connection between two different networks and the relay-to-direct upgrade (only relayed transfers have been seen); netlab scenarios that run a real workload        |
| 4 Identity, offers, notifications  | Partial     | Pairing with words confirmed on both sides, contacts and trust, offers that survive restarts, offline outbox, `recv` prompts and `--auto` with quarantine, daemon install                                                         | Windows notifications report unavailable; macOS helper; service install is untested on macOS and Windows                                                                     |
| 5 TUI and npm release              | In progress | Daemon side is merged: live progress for `get`, `recv` and `send --wait`, transfer list, offer manifest, settings, presence and pairing events. CI, build and release workflows are merged but have never run (nothing is pushed) | The Ink TUI and its six screens, shell completions, `config`, `daemon logs`, history search; first real run of the workflows                                                 |
| 6 Waiting Room games               | Partial     | `packages/arc-games` is merged: Dino Dash, Snake, scores, a terminal harness (`play.ts`) and tests                                                                                                                                | Showing a game on the Transfer screen, which needs the Phase 5 TUI                                                                                                           |
| 7 Benchmark lab and tuning         | Not started | Early `arc-bench` harness                                                                                                                                                                                                         |                                                                                                                                                                              |
| 8 Advanced sharing                 | Not started | `.arcignore` already applies to sends                                                                                                                                                                                             |                                                                                                                                                                              |
| 9 Flutter GUI and mobile           | Deferred    |                                                                                                                                                                                                                                   |                                                                                                                                                                              |
| 10 Hardening and 1.0               | Not started |                                                                                                                                                                                                                                   |                                                                                                                                                                              |

## How it was verified

| Check                                                                                                     | Environment                                   | Result                                                                                              |
| --------------------------------------------------------------------------------------------------------- | --------------------------------------------- | --------------------------------------------------------------------------------------------------- |
| `cargo clippy --workspace --all-targets -D warnings`, and `cargo clippy -p arcd`                          | Linux (GitHub Codespace)                      | Clean                                                                                               |
| `cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu`                                   | Cross-compiled on Linux                       | Clean                                                                                               |
| `cargo nextest run --workspace`                                                                           | Linux                                         | 164 of 164 pass                                                                                     |
| `cargo deny check`                                                                                        | Linux                                         | Pass                                                                                                |
| biome (packages, scripts, infra), `tsc`, knip, vitest                                                     | Windows                                       | Clean; 45 of 45 tests pass                                                                          |
| `scripts/e2e-two-daemons.mjs`: two real daemons driven through the CLI                                    | Linux, one machine, LAN-only mode             | 22 of 22 pass, including a daemon killed mid-download that restarts it                              |
| The same script with a release `x86_64-pc-windows-gnu` daemon                                             | Native Windows 11, one machine, LAN-only mode | 21 of 21 pass (run before the fixes below)                                                          |
| Windows daemon with spaces in its data and file paths; `daemon install --dry-run`                         | Native Windows 11, hybrid mode                | Pass                                                                                                |
| 50 MiB file, Codespace to WSL                                                                             | Two networks, through a public relay          | Received file matches (SHA-256); about 120 KB/s, with the relay reporting that it was throttling    |
| 5 MiB file and a nested folder, native Windows to Codespace                                               | Two networks, through a public relay          | Received files match (SHA-256); the 5 MiB file took 42 s                                            |
| 256 MiB file, two daemons on one Codespace forced through a local `iroh-relay` 1.6.0 with an access token | Loopback relay, release build                 | Received; about 42 MiB/s. A daemon without the token is refused by the relay                        |
| 4 MiB file, same two daemons forced through the public n0 relay (52 ms away)                              | Same Codespace                                | About 119 KiB/s: the public relay's throttle is the limit, even with both ends on one fast network  |
| 5 MiB file and a nested folder, Codespace to native Windows and to WSL, with the fixed builds             | Two networks, through a public relay          | Received files match (SHA-256), empty subfolder kept, no staging folders left; about 43 s for 5 MiB |

Testing between machines found three bugs, all fixed:

- Downloads allowed only one second to connect, so transfers between Windows and the Codespace failed in both directions. Confirmed fixed in both directions.
- Empty `.arc-tmp` folders stayed in the destination. Covered by the end-to-end script and seen fixed on Windows and WSL.
- A command run while the daemon was still starting failed with "daemon already running". The CLI now waits.

**Not tested yet:**

- `infra/relay/bootstrap-vm.sh`, Let's Encrypt, the firewall rules and AWS costs on a real VM (no account was used); real relay throughput across continents.
- A direct (hole-punched) or IPv6 connection between two networks; pairing and offers across the internet.
- Rust unit and integration tests on native Windows; they are only linted there.
- The Windows Credential Manager key store (test runs used the development keyfile) and a real service install.
- The MSVC build that would actually ship, and anything on macOS or ARM.
- A LAN transfer between two physical machines.
- That a resumed download re-fetches no verified data (the test checks the final hash only).

## Known limitations

| Area         | Limitation                                                                                                                                                                                                                                                                                                                        |
| ------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Folders      | Sending a folder that holds exactly one file drops its empty subfolders                                                                                                                                                                                                                                                           |
| Cancel       | Cancelling a ticket share does not revoke the ticket                                                                                                                                                                                                                                                                              |
| Pause        | Pausing while a received folder is being published can leave "keep both" duplicates after resume                                                                                                                                                                                                                                  |
| Resume       | A download from a ticket is recorded when it starts and restarted by itself when the daemon starts again, reusing stored blocks. The record keeps the ticket, so an expired ticket stops the restart. Pausing and then killing the daemon leaves it paused until `get` is run again. The chunk bitfield in the record is not used |
| Sending      | There is no way to override the refusal to share `/` or the home folder                                                                                                                                                                                                                                                           |
| CLI          | `--approve` is rejected until it is implemented                                                                                                                                                                                                                                                                                   |
| Windows      | Toast notifications report unavailable; the scheduled-task service install has not run on Windows                                                                                                                                                                                                                                 |
| Offers       | `offers.manifest` returns only the file names the sender listed (a handful); the full list is known after download starts                                                                                                                                                                                                         |
| Presence     | `contacts.presence` probes on request; nothing polls in the background                                                                                                                                                                                                                                                            |
| Relays       | The relay list is unordered: the endpoint picks its home relay by latency, so an own relay is used when it is nearest, not always                                                                                                                                                                                                 |
| Interrupting | Killing the `arc get` process leaves the download running in the daemon; use `arc cancel`                                                                                                                                                                                                                                         |
| Performance  | The first daemon start takes several seconds (about 7 s on the Codespace) while the encrypted development keyfile is created; restarts are faster                                                                                                                                                                                 |

## Built but not wired in

Kept because the roadmap needs them. Either connect them or delete them when their phase is planned.

- Chunk bitfield, `PersistThrottle` and `verify_existing_chunk` (Phase 2). Resume records are used now; downloaded blocks are tracked by the transport store, not by the bitfield.
- Notification actions and push hook in `arc-notify` (Phases 4 and 5).
- Peer path probing: `probe_peer_path`, `peer_path_info` (`doctor --peer`, Phase 3).
- `register_transfer_source`.

## Closing the partial items

None of these can be closed by more code alone; each needs a run that has not happened.

| Item                    | Evidence needed                                                                                                                                               | Effort                                   |
| ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------- |
| Phase 1: LAN transfer   | 1 GiB between two physical machines with no internet                                                                                                          | About 30 minutes, needs a second machine |
| Phase 2: Gate G1        | Benchmark on real hardware, including the small-file target                                                                                                   | Half a day                               |
| Phase 2: resume records | Done for ticket downloads; a restart after kill -9 is in the e2e script. Still open: show that a restart re-fetches no verified data, and the same for offers | Half a day                               |
| Phase 3: direct path    | A transfer that reports a direct route between two networks, via IPv6 or an own relay                                                                         | Needs an own relay or a public IPv6 host |
| Phase 3: relay kit      | `infra/relay/bootstrap-vm.sh` on a real VM, and throughput measured                                                                                           | Half a day plus an AWS account           |
| Phase 4: notifications  | Wire them to offers; Windows and macOS helpers                                                                                                                | 2 to 3 days                              |
| Windows and macOS       | Native Rust tests, MSVC build, macOS and ARM builds                                                                                                           | Needs the branch pushed so CI can run    |
| Phase 5                 | Ink TUI, completions, `config`, `daemon logs`, history search                                                                                                 | About 2 weeks (estimate)                 |

## What comes next

1. **Finish verification:** the items under "Not tested yet".
2. **CI/CD** (workflows are merged but have never run; they need the branch pushed):
   - Fail when `cargo test` changes `generated/ipc.ts`.
   - Run the two-daemon script; lint the shipped build (`cargo clippy -p arcd`).
   - Get the Windows and macOS test jobs green; Windows tests have never run, so expect failures.
   - Check that the coverage job and the package smoke job still match the repository.
   - Build all eight targets, release on tags with npm trusted publishing and provenance, claim the `@arc-share` scope.
3. **Close the Phase 1 to 4 gaps** in the table above, starting with a two-machine LAN and internet test and the Gate G1 hardware run.
4. **Phase 5.** The daemon side is done (progress events, `transfers.list`, `offers.manifest`, `config.get/set`, `pair.changed`, `contacts.presence`, desktop notifications for get and pairing). Next: the Ink TUI, shell completions, `config`, `daemon logs` and history search.
5. Phases 6 to 10 as written in the plan. Phase 9 stays deferred.
