# Arc — Unified Implementation Plan (v3)

Rust engine. npm package with TUI and CLI. Games while you wait. Notifications and accept/decline everywhere.

Date: 2026-12-03. Replaces: `arc-implementation-plan.md`, `arc-implementation-plan-revised.md`, `arc-implementation-plan-open-source.md`.
Place this file at `docs/ARC-PLAN.md`. This is the design; what is built so far is in `docs/STATUS.md`.

---

## 0. What changed since the old plans

The three old plans were written against a 2026 snapshot. Research on 2026-12-03 found these corrections. Each one changes a design decision.

| #   | Old plan said                                                          | Found                                                                                                                                                                                                                                                     | Consequence                                                                                             |
| --- | ---------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------- |
| 1   | iroh 1.0 stable, use `iroh-blobs` for transfer                         | iroh 1.0 shipped 2026-06-15. `iroh-blobs` is **0.104** (2026-10-28) and starts a canary series toward 1.0. Its README still says "not yet production quality". `irpc` 1.0 shipped 2026-11-10.                                                             | Pin `iroh` 1.x and `iroh-blobs` 0.104.x. Hide blobs behind our own `DataPlane` trait so we can swap it. |
| 2   | Transport built on `quinn` + `rustls`                                  | iroh uses **noq** (n0's QUIC fork, multipath) since 0.96.                                                                                                                                                                                                 | Tune `QuicTransportConfig` (noq), not quinn.                                                            |
| 3   | `discovery::mdns::MdnsDiscovery`, `RelayMode`, `iroh-relay:1.0.0-rc.0` | Discovery is now "address lookup". mDNS is a separate crate, `iroh-mdns-address-lookup`, and is **off by default**. Presets are `presets::N0` and `presets::Minimal`.                                                                                     | Rewrite all transport code against the 1.x API. Pin the stable relay image.                             |
| 4   | "~90% of connections go direct"                                        | No measurement exists for our users. The revised plans already removed it.                                                                                                                                                                                | Keep it removed. Measure in the benchmark lab (§9).                                                     |
| 5   | iroh-blobs gives near line-rate "for free"                             | iroh issue #4286 (2026): on a real Wi-Fi 6 + 2.5 GbE LAN, `iperf3` reached ~110 MB/s. iroh-blobs reached 42–50 MB/s with BBR and **~1.3 MB/s with CUBIC**. Maintainers suspect a congestion-control defect in noq 0.18 on links with mild loss or jitter. | Speed is not guaranteed. Phase 2 has a **benchmark gate** and a fallback data plane (§3.9).             |
| 6   | `spake2` for pairing (unaudited)                                       | 1Password's `cpace` crate (CPace-Ristretto255, CFRG-selected balanced PAKE) had a Cure53 audit with no significant findings.                                                                                                                              | Use CPace. Keep `opaque-ke` as the aPAKE option.                                                        |
| 7   | `ratatui` TUI                                                          | You want an npm package. Ink 7 (Node 22+, React 19.2+) fits. OpenTUI needs Bun and Zig; its Node support passes acceptance tests on one Node version only.                                                                                                | Ink 7 on Node. No Rust TUI in v1 (§7).                                                                  |
| 8   | "Official Node bindings" make npm easy                                 | `@number0/iroh` (napi-rs) exposes endpoints and streams. Its docs show no blobs API. macOS builds are arm64 only.                                                                                                                                         | Do not build on it. Ship our own Rust binary through npm platform packages (§7.1).                      |
| 9   | Section numbers (`§17.10–17.6`) and cross-links in the old files       | Several were wrong after the revisions.                                                                                                                                                                                                                   | All references in this file are re-numbered.                                                            |

Merge rules used:

- Base text: the open-source version (superset of the revised one, plus the contribution model).
- Identity model: the revised one (display name + key fingerprint). No global `@username` in v1.
- Unmeasured claims: removed.
- Zero-network section (old §18): kept, shortened (Appendix A).
- New: npm package, TUI/CLI dual mode, games, notifications and acceptance, concurrency design, full edge-case catalog.

---

## 1. Product definition

**Promise.** Pick a person and files. Arc finds the best path, falls back to an encrypted relay when needed, and delivers the files with resumable, verified transfer. The receiver gets a notification and accepts or declines. It works on a LAN with no internet and across the internet with no port-forwarding.

**Users, three ways in:**

1. `npx arc-share` (TUI) for people who want a screen.
2. `arc send file --to dj-7F3A` (CLI) for scripts and servers.
3. Later: Flutter GUI over the same engine.

### 1.1 Non-goals

- No cloud storage. No accounts. No server copy of your files.
- No VPN or mesh network.
- No continuous multi-way folder sync in v1. (Folder "live" shares come in Phase 8.)
- No custom crypto primitives. Every operation uses a reviewed crate.
- No Rust TUI in v1.

### 1.2 Design principles

1. **Compose, do not reinvent.** NAT traversal, QUIC, TLS 1.3 and verified streaming come from iroh.
2. **Offline is first-class.** A LAN with no internet must work with no code path that needs the internet.
3. **Process split.** A Rust daemon owns the network and disk. The UI is a separate process. A slow UI or a running game never slows a transfer.
4. **Bounded everything.** Every queue, buffer, pending offer, and retry has a limit.
5. **Measure before claiming.** No speed or direct-connection claim ships without a recorded benchmark.
6. **Pure Rust dependencies where possible.** No OpenSSL, no RocksDB. Keeps images small and cross-compiles simple.
7. **Treat both ends as untrusted.** That includes your own disk and the remote's filenames.
8. **The core is a library.** TUI, CLI and GUI are thin clients.

---

## 2. Architecture

```mermaid
graph TD
    subgraph Clients["Clients (separate process)"]
        TUI["arc TUI<br/>Node 22 + Ink 7"]
        CLI["arc CLI<br/>plain / --json"]
        GUI["Flutter GUI (later)"]
    end

    IPC["Local IPC<br/>JSON-RPC 2.0 + event stream<br/>Unix socket / Windows named pipe"]

    subgraph Daemon["arcd (Rust, always-on)"]
        CORE["arc-core<br/>offer state machine, scheduler, policy"]
        NOTIF["notifier<br/>OS notifications, push hooks"]
        IDENT["identity + trust"]
        STORE["storage (redb)"]
        PLANE["DataPlane trait"]
    end

    BLOBS["iroh-blobs plane"]
    STRIPE["arc-stripe plane (fallback)"]
    NET["iroh 1.x<br/>noq QUIC, multipath, hole-punch, relay"]
    LAN["LAN peer"]
    WAN["Internet peer"]

    TUI --> IPC
    CLI --> IPC
    GUI --> IPC
    IPC --> CORE
    CORE --> NOTIF
    CORE --> IDENT
    CORE --> STORE
    CORE --> PLANE
    PLANE --> BLOBS
    PLANE --> STRIPE
    BLOBS --> NET
    STRIPE --> NET
    NET --> LAN
    NET --> WAN
```

### 2.1 Why a separate daemon

| Need                                    | Why a daemon solves it                                                        |
| --------------------------------------- | ----------------------------------------------------------------------------- |
| Notifications while no terminal is open | Something must listen. Only an always-on process can.                         |
| Games must not slow transfers           | Game and renderer run in the client process. The daemon never waits for them. |
| Quit the TUI without killing a transfer | The transfer belongs to the daemon.                                           |
| One protocol for TUI, CLI, GUI          | All three speak the same local IPC.                                           |
| Crash isolation                         | A UI crash cannot corrupt a half-written file.                                |

Alternative considered: an in-process native addon (napi-rs). It removes IPC but ties transfers to the UI process and cannot notify when closed. Keep it as an optional embedding API later, not the default.

### 2.2 Rules that keep it modular

- `arc-core` never imports iroh types. It uses the `Transport`, `DataPlane`, `Clock`, `Fs` and `EventSink` traits. This enables fake implementations for deterministic tests.
- Clients never touch the network. They only call IPC.
- IPC types live in one crate. TypeScript types are generated from it (use `ts-rs` or `specta`; verify current state before choosing).

### 2.3 Repository layout (monorepo)

What exists today:

```
arc/
├── crates/
│   ├── arc-core/           # engine/ (transfer lifecycle), state/ (offers), policy, traits
│   ├── arc-proto/          # wire messages (postcard), tickets, versioning, caps
│   ├── arc-ipc/            # JSON-RPC schema/, framing, local sockets, generated TS types
│   ├── arc-transport-iroh/ # iroh endpoint and control stream; plane/ is the blobs data plane
│   ├── arc-identity/       # pairing/ (CPace + words), storage/ (key stores), trust
│   ├── arc-storage/        # redb; store/ is one file per record kind
│   ├── arc-safety/         # path/ sanitising and publishing, drift, ignore rules, disk, escaping
│   ├── arc-notify/         # desktop and push notification adapters
│   ├── arcd/               # daemon: startup, server, pumps, identity/, rpc/
│   ├── arc-bench/          # benchmark harness binary
│   └── xtask/              # netns/docker scenario runner
├── packages/
│   └── arc-share/          # npm root: bin `arc`; commands/ is one file per command group
├── scripts/                # two-daemon end-to-end test, platform package generator
├── infra/                  # relay compose + config, netlab image
├── docs/                   # ARC-PLAN.md, STATUS.md, ADRs, benchmark reports
└── .github/workflows/
```

Planned, not created yet: `arc-plane-stripe` (only if Gate G1 requires a fallback data plane), `packages/arc-games`, generated `packages/platform/` (`@arc-share/arcd-<os>-<cpu>[-libc]`), `fuzz/`, `apps/flutter_gui/`.

Contribution areas and labels (from the open-source plan): networking, core, protocol, identity, storage, tui, games, notifications, npm-packaging, testing, benchmark, docs, security, experimental, good-first-issue.

Contribution rules:

1. Small, reviewable changes.
2. No frontend code in `arc-core`. No iroh types in `arc-core`.
3. Every bug fix in protocol, transfer, storage or networking adds a regression test.
4. Document measured results with their environment.
5. Mark unfinished features `experimental` in code and docs.
6. Security-sensitive changes need a second reviewer.

---

## 3. Concurrency and performance design

Goal: move bytes as fast as the slowest of {network, source disk, destination disk}, with bounded memory and no UI interference.

### 3.1 Pipeline

Send side:

```
scan/stat → hash (BLAKE3 + bao outboard) → manifest → [offer] → serve chunks
                  rayon pool                                    tokio tasks
```

Receive side:

```
network (QUIC streams) → verify (bao) → write queue → disk (pwrite) → fsync once → atomic rename
       tokio                 inline         bounded      blocking pool
```

Each arrow is a **bounded channel**. A full channel stops the producer. That is the backpressure path: slow disk → full write queue → stalled stream reads → QUIC flow control → sender slows. Memory stays flat.

### 3.2 Thread pools

| Pool                          | Work                                         | Rule                                                                             |
| ----------------------------- | -------------------------------------------- | -------------------------------------------------------------------------------- |
| tokio multi-thread            | network, control, IPC, timers                | Never block. Never hash large buffers here.                                      |
| rayon (hash pool)             | BLAKE3 over large files, outboard build      | Size = cores − 1 (min 1). Separate from tokio.                                   |
| disk pool (dedicated threads) | `pread`/`pwrite`, `fallocate`, rename, fsync | Large aligned buffers (start 1–4 MiB). Cap threads (start 4 on SSD, 1–2 on HDD). |
| UI thread (client process)    | render, input                                | Separate process. Out of scope for the daemon.                                   |

Do not call `tokio::fs` in the hot path; it hops to a blocking thread per call. Use explicit blocking tasks with big buffers.

### 3.3 Hashing

- BLAKE3 is SIMD-accelerated. For large local files use memory-mapped, multi-threaded hashing (`blake3` crate `update_mmap_rayon`; verify the feature flag).
- Receiver verifies **while streaming** (bao verified streaming). It never rehashes verified ranges on resume.
- Sender hashes once per share and stores the outboard. Re-share of an unchanged file (same size + mtime + inode) skips hashing.
- Hash cost must stay under 10% of one transfer's wall time on a 1 GbE LAN. Track it in the benchmark.

### 3.4 Parallel streams

- One iroh connection per peer pair (multipath handles paths inside it).
- Within one large file, run N concurrent streams over disjoint byte ranges. Start with `N = clamp(BDP / chunk, 2, 16)`, then adapt from measured throughput.
- For many small files, use a work-stealing queue with a bounded number of in-flight files (start 32). Batch small files into one request to avoid round-trip per file.
- Start QUIC windows from the values used in iroh issue #4286 (`stream_receive_window` 32 MiB, `send_window` 64 MiB), then tune per path with the benchmark.

### 3.5 Disk strategy (receiver)

1. Check free space for the whole selection before accepting. Reserve 5% headroom.
2. Create `.arc-tmp/<root-hash>.partial` on the **same volume** as the destination (so rename is atomic).
3. Preallocate (`fallocate` on Linux, `set_len` elsewhere) to avoid fragmentation and catch ENOSPC early.
4. `pwrite` verified ranges at their offsets (out-of-order is fine).
5. One `fsync` at the end (not per chunk). Persist resume bitfield every N MiB or T seconds, not per chunk.
6. Publish with atomic `rename`. Then set metadata and fsync the directory.
7. Same-volume local copies (from the cache) use reflink when the filesystem supports it.

### 3.6 Congestion control

Do not choose by theory. Issue #4286 shows controller choice can swing throughput 30×. Make the controller configurable, benchmark BBR and CUBIC per path class in Phase 2, and record the winner in an ADR. Re-run on every iroh upgrade.

### 3.7 Platform datapath

- Linux: iroh uses GSO/GRO and `recvmmsg`. Verify they are active in our build (check at startup, log it).
- macOS: iroh has a `fast-apple-datapath` feature (maintainer comment in #4286). Test with and without it. Maintainers say GRO/GSO is weaker on macOS, so expect lower peak speed there.
- Windows: record the achieved UDP segmentation support in `arc doctor`.
- io_uring: the iroh maintainer reports it is better than `sendmsg`+GSO but "not orders of magnitude". Skip until the benchmark proves a disk or syscall bottleneck.

### 3.8 Build and runtime settings

- `lto = "fat"`, `codegen-units = 1`, `opt-level = 3`. Keep `panic = "unwind"` in the daemon so a task panic cannot kill all transfers; catch at the task boundary.
- Static musl builds: replace the musl allocator with `mimalloc` (musl's default allocator is slow under multi-thread load).
- No `target-cpu=native` in release builds (portability).
- Optional PGO build for the published binary after Phase 7.

### 3.9 Data plane decision (Gate G1, Phase 2)

`DataPlane` is a trait with two implementations:

| Plane    | What it is                                                                                   | When to use                   |
| -------- | -------------------------------------------------------------------------------------------- | ----------------------------- |
| `blobs`  | `iroh-blobs` (BLAKE3 verified streaming, collections, resume bitfields)                      | Default if it passes the gate |
| `stripe` | Our own protocol on iroh streams: bao-verified ranges, N parallel streams, our own scheduler | If `blobs` fails the gate     |

**Gate G1.** Before Phase 3 starts, run the benchmark (§9) on: wired 1 GbE, wired 2.5 GbE, Wi-Fi 6 (same router), and a netem-shaped WAN. Targets (set now, change only with a written reason):

- Wired LAN: ≥ 80% of `iperf3` goodput, disk-to-disk on NVMe.
- Wi-Fi LAN: ≥ 70% of `iperf3` on the same radio, same minute.
- Many small files (100,000 × 4 KiB): within 2× of `rsync` over SSH on the same link.
- Memory: ≤ 128 MiB RSS per active transfer.

If `blobs` misses a target, build `stripe` for the failing class. If iroh/noq fixes the defect upstream, re-run and drop `stripe`. Keeping the trait means no rewrite either way.

### 3.10 Concurrency correctness tooling

| Tool                             | Use                                                                                                                                                                           |
| -------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `loom`                           | Exhaustive interleavings for any lock-free structure or custom atomics.                                                                                                       |
| `shuttle`                        | Randomised scheduling tests for async tasks (scheduler, resume bitfield, cancellation).                                                                                       |
| `turmoil`                        | Deterministic multi-host simulation of the offer/transfer state machines against a **fake `Transport`** (iroh opens its own sockets, so turmoil cannot simulate iroh itself). |
| `miri`                           | Any `unsafe` code. Keep `unsafe` to one reviewed module.                                                                                                                      |
| TSan / `cargo careful` (nightly) | Nightly CI lane.                                                                                                                                                              |
| `tokio-console`                  | Local diagnosis of stuck tasks.                                                                                                                                               |
| `samply` / `flamegraph`, `dhat`  | CPU and allocation profiling.                                                                                                                                                 |

---

## 4. Identity, trust and pairing

### 4.1 Names

A username is a label. The identity is a key.

```
@dj-7F3A         = display name "dj" + 4 hex chars of the identity key fingerprint
Identity key     = long-term Ed25519 (the person)
Device key       = per-install Ed25519, signed by the identity key (the machine)
```

- Collisions are harmless: `@dj-7F3A` and `@dj-C921` coexist.
- Sending to `@dj-7F3A` tries every reachable device of that identity and uses the first that connects.
- No global namespace in v1. An optional signed directory (via iroh pkarr/DNS) is a later feature.
- Display the full fingerprint on the contact screen. Show the short form everywhere else.

### 4.2 Pairing

1. One side shows a one-time code (words or digits) and a QR code. The code expires in 5 minutes and works once.
2. Both sides run **CPace** with the code as the weak secret. An attacker gets one guess per attempt.
3. After the key exchange, devices swap signed identity + device records and pin them.
4. Optional **short authentication string** (SAS): both screens show the same 4 words. Users compare them aloud. Offer this for high-risk contacts.
5. Rate-limit pairing: 5 failed attempts burn the code.

Fallbacks: `opaque-ke` if a server-assisted aPAKE is ever needed. Treat any PAKE as unaudited-by-us until the Phase 10 review.

### 4.3 Trust modes

| Mode                       | Behaviour                                          | Default for        |
| -------------------------- | -------------------------------------------------- | ------------------ |
| Ask every time             | Every offer needs explicit accept                  | Everyone at first  |
| Auto-accept rules          | Per contact: auto-accept up to size S, to folder F | Your own devices   |
| Drop-box (opt-in, warning) | Anyone with today's code can send                  | Event kiosks       |
| Block                      | Offers dropped silently, no notification           | Revoked or blocked |

### 4.4 Anonymous one-off share

Sender creates a ticket (endpoint address + content hash + optional passphrase + expiry). Any channel carries it. Receiver runs `arc get <ticket>`. Optional `--approve` makes the sender confirm each downloader (use the provider-side authorization hook in iroh-blobs; verify the exact hook name).

### 4.5 Revocation

Removing a contact deletes its keys, adds them to a local revocation set, kills active sessions, and drops queued offers. Re-adding requires full pairing.

### 4.6 Keys at rest

OS keyring first (`keyring` crate). Headless Linux fallback: passphrase-encrypted file (`age`). If no keyring and no passphrase, refuse to start non-interactively and say why. File mode 0600 everywhere.

### 4.7 Privacy of discovery

mDNS announces your endpoint ID to everyone on the LAN. A connected peer can also learn your IP addresses. Add `advertise = false` ("hidden mode"): do not announce, but still listen and dial known contacts. Default: announce only while the TUI or a pairing session is active.

---

## 5. Networking modes and "works anywhere"

### 5.1 Modes

| Mode             | Address lookup                  | Relay    | Use                              |
| ---------------- | ------------------------------- | -------- | -------------------------------- |
| Air-gapped LAN   | `iroh-mdns-address-lookup` only | disabled | No internet                      |
| Hybrid (default) | mDNS + DNS/pkarr lookup         | fallback | Normal                           |
| Manual ticket    | none                            | optional | VLAN-isolated LANs, no discovery |
| `--lan-only`     | mDNS                            | disabled | Guarantee nothing leaves the LAN |
| `--force-relay`  | any                             | forced   | Hide your IP from the peer       |

Because iroh dials by key, a device that moves from Wi-Fi to cellular keeps its identity. Arc does not reimplement path selection. It reads `PathInfo` and shows it.

### 5.2 Reachability while the app is closed

- `arcd` runs at login and keeps its home-relay connection. Peers dial your key.
- `arc daemon install` registers: systemd user unit (Linux), LaunchAgent (macOS), Run key or Task Scheduler entry (Windows). Uninstall removes it.
- Without the daemon installed, offers arrive only while `arc` is open. Say so in the UI.

### 5.3 Peer offline

By design Arc stores no file content on a server.

- Sender queues the **offer** locally (outbox) and retries with backoff (1 s → 5 min cap, jitter) until the offer's TTL (default 24 h).
- Sender must stay online (the daemon can) for the receiver to download.
- Optional, later: a self-hosted encrypted **mailbox** that holds only the tiny signed offer, plus a push wake-up (ntfy/UnifiedPush). Label: Experimental.

### 5.4 Relay

Use the official `n0computer/iroh-relay` image. Pin the **stable 1.x tag**, not `1.0.0-rc.0`. Config sketch is unchanged from the old plans (`infra/relay/relay.toml`, ACME TLS). Public relay support for 0.35.x ends 2026-12-31, so no old iroh versions in the supported set.

### 5.5 `arc doctor`

Report only facts Arc can determine: interfaces, IPv4/IPv6, outbound UDP, mDNS availability, relay reachability, UDP segmentation offload status, observed path kind for a test peer. Do not guess NAT type or promise direct connectivity.

---

## 6. Notifications and acceptance

### 6.1 Offer lifecycle

```
Created → Queued → Delivered → Pending ─┬→ Accepted (all | subset) → Transferring → Verifying → Complete
                                         ├→ Declined
                                         ├→ Expired (TTL)
                                         ├→ Cancelled (by sender)
                                         └→ Failed (reason)
```

Wire messages (postcard, ALPN `arc/1`; breaking change = new ALPN, per iroh's own lesson that clever compatibility schemes rot):

| Message             | Fields                                                                                                                      |
| ------------------- | --------------------------------------------------------------------------------------------------------------------------- |
| `Hello`             | protocol version, capability bits, device record                                                                            |
| `Offer`             | offer id (random 128-bit), manifest root hash, summary (file count, total bytes, ≤5 top names, note ≤256 bytes), expires_at |
| `OfferReply`        | `Accept{selection}` / `Decline{reason}` / `Defer`                                                                           |
| `Cancel`            | offer id                                                                                                                    |
| `Progress` / `Done` | optional, for sender-side display                                                                                           |

The summary reaches only an authenticated peer over the encrypted channel. All strings are length-capped and escaped before display (§13.3).

### 6.2 Delivery channels

An incoming offer fires on **all enabled channels at once**. The first answer wins. The rest are dismissed.

| Channel               | Where                 | Notes                                                   |
| --------------------- | --------------------- | ------------------------------------------------------- |
| TUI banner            | `arc` open            | Pauses any running game. Accept/Decline/Details keys.   |
| CLI prompt            | `arc recv` foreground | Plain-text y/n/select. `--json` emits an event instead. |
| Desktop notification  | OS                    | Accept/Decline buttons where the OS allows (below).     |
| Terminal bell / OSC 9 | any terminal          | Cheap fallback when the terminal supports it.           |
| Push hook (opt-in)    | ntfy/webhook          | For phones. Sends no file names unless enabled.         |

### 6.3 Desktop notification capability

| OS          | Action buttons               | Plan                                                                                                                                                                               |
| ----------- | ---------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Linux (XDG) | Yes (server-dependent)       | `notify-rust` actions. Detect server capability `actions`; else click-to-open.                                                                                                     |
| Windows     | Yes (toast)                  | `tauri-winrt-notification`-style toast with an app identity (AUMID, installed at `arc daemon install`). Verify current crate.                                                      |
| macOS       | Needs an app bundle identity | A bare CLI cannot show reliable buttons. Ship a tiny signed helper `Arc Notifier.app` inside the platform package. Fallback: plain notification; click runs `arc open <offer-id>`. |

Rule: every notification must work with **click-to-open** even when buttons are unavailable. Accept never happens by a single accidental click on a non-button banner; the click opens the details view.

### 6.4 Policy engine

Evaluated in order on every offer (first match wins):

1. Blocked identity → drop silently.
2. Unknown identity → show as "unknown device", never auto-accept. Rate limit: 3 offers per hour.
3. Per-contact rule match (size ≤ S, file type allow-list, destination) → auto-accept.
4. Global caps: max 20 pending offers, max 5 per peer, max 1 TiB per offer (configurable). Over cap → reject with a reason.
5. Quiet hours → queue, do not notify, show on next open.
6. Otherwise → pending, notify.

Dedupe by `(identity, manifest root hash)`. A repeat of a declined offer within 10 minutes is dropped.

### 6.5 Acceptance details

- Preview: sender name + fingerprint, count, total size, first five names, note, free space on target volume, estimated time using current path info.
- Folder offers: receiver may tick a subset before accepting (needs the manifest; manifest fetch is cheap and happens before data).
- Destination: default `~/Downloads/Arc/<sender>/`. Per-contact override. Move/copy afterwards from the TUI file pane.
- After completion: notify "done" with Open / Show in folder. After failure: notify with reason and Retry.
- Quarantine: set the OS "downloaded from internet" marker on received files (macOS `com.apple.quarantine` xattr, Windows Zone.Identifier stream) unless the contact is marked fully trusted. Never auto-execute anything.

### 6.6 Daemon event model

- Event bus per client with a **resume cursor**. A reconnecting client replays missed offer events (offers persist in `redb`).
- Progress events coalesce to ≤ 10 Hz per transfer. State changes are never dropped.
- If a client is too slow, drop progress, keep state.

---

## 7. npm package: TUI and CLI

### 7.1 Distribution

```
arc-share                    (root; bin "arc"; TypeScript launcher + UI)
@arc-share/arcd-darwin-arm64
@arc-share/arcd-darwin-x64
@arc-share/arcd-linux-x64-gnu     @arc-share/arcd-linux-x64-musl
@arc-share/arcd-linux-arm64-gnu   @arc-share/arcd-linux-arm64-musl
@arc-share/arcd-win32-x64-msvc    @arc-share/arcd-win32-arm64-msvc
```

- Root lists exact-version platform packages in `optionalDependencies`. npm installs only the matching one (`os`, `cpu`, `libc` fields). This is the pattern napi-rs documents, and it works for plain binaries too.
- **No `postinstall` script.** No binary download at install time. Works with `npm install --ignore-scripts` and in locked-down CI.
- Release through GitHub Actions with npm **trusted publishing** (OIDC, no stored token) and **provenance**. Needs npm ≥ 11.5.1 on the runner.
- The package name `arc-share` and the command `arc` need an availability check. Allow a second bin alias (`arcsend`) if `arc` collides with other tools on PATH.
- Runtime requirement: Node ≥ 22 (Ink 7). Print a clear error on older Node.
- Zero-install: `npx arc-share` and `npx arc-share send ./file`.
- Later channels: Homebrew, winget, scoop, `cargo install arc-cli`, Docker image, Node SEA or Bun-compiled single binary.

### 7.2 Mode selection

| Invocation                         | Mode                                                    |
| ---------------------------------- | ------------------------------------------------------- |
| `arc` (TTY)                        | TUI home                                                |
| `arc <path>` (TTY)                 | TUI in share mode with the path preloaded               |
| `arc <path> --to <peer>`           | CLI send, progress bar if TTY, plain lines otherwise    |
| `arc recv`                         | CLI receive loop with prompts                           |
| any command + `--json`             | Newline-delimited JSON events, no colour, stable schema |
| non-TTY stdout, `CI=1`, `--no-tui` | Never opens the TUI                                     |
| `NO_COLOR`, `--no-color`           | No colour                                               |

Exit codes (stable): 0 ok, 1 generic failure, 2 usage, 3 declined by peer, 4 peer unreachable, 5 integrity failure, 6 cancelled, 7 disk full, 8 permission, 130 SIGINT.

### 7.3 Commands

| Command                                  | Purpose                                            |
| ---------------------------------------- | -------------------------------------------------- |
| `arc` / `arc <path>`                     | TUI / TUI share mode                               |
| `arc send <paths…> --to <peer> [--note]` | Send                                               |
| `arc get <ticket>`                       | Download from a ticket                             |
| `arc recv [--auto]`                      | Receive loop                                       |
| `arc pair` / `arc pair <code>`           | Pairing                                            |
| `arc contacts [ls                        | rm                                                 | trust  | block]` | Contacts  |
| `arc history [--search]`                 | History                                            |
| `arc verify <path>`                      | Re-check a received file against its recorded hash |
| `arc doctor`                             | Diagnostics                                        |
| `arc benchmark`                          | Benchmark harness                                  |
| `arc daemon [start                       | stop                                               | status | install | uninstall | logs]` | Daemon |
| `arc config`                             | Settings                                           |
| `arc games`                              | Open the Waiting Room directly                     |
| `arc watch <folder>`                     | Live folder share (Phase 8)                        |

Shell completion for commands, paths and contact names via generated completions.

### 7.4 TUI framework decision

| Option                              | Verdict                                                                                                                                                                             |
| ----------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Ink 7 (Node ≥ 22, React ≥ 19.2)** | **Chosen.** Runs on plain Node, easy `npx`. Has alternate-screen mode, `useWindowSize`, bracketed paste hook, synchronized output.                                                  |
| OpenTUI                             | Zig core, Bun runtime. Node support has narrow acceptance tests (one Node version, no React lane). Rejected for a Node-based npm package. Revisit if we ship a Bun-compiled binary. |
| ratatui (Rust)                      | Technically sound. Rejected only because we want `npx` distribution and a fast UI iteration loop in TypeScript.                                                                     |
| blessed / terminal-kit              | Unmaintained or heavy. Rejected.                                                                                                                                                    |

Known Ink limits and our answers:

- ~30 FPS render throttle → fine for a dino game (sim at 60 Hz, draw at 30).
- 50+ MB RSS → acceptable; the engine is a separate process.
- Full-frame diff cost → keep the game canvas small (≤ 80×24 cells) and measure in the Phase 0 spike.

### 7.5 TUI screens

1. **Home**: contacts (online dot, path kind), pending offers, recent activity.
2. **Share**: file pane (multi-select, ignore patterns), destination picker, note.
3. **Transfer**: per-file progress, route (`direct · LAN` / `relay` / `direct · internet`), RTT, throughput (measured), ETA, chunks verified, **Waiting Room** (games).
4. **Offer details**: preview, subset picker, accept/decline.
5. **Contacts / Pair**: code, QR, SAS.
6. **History**, **Doctor**, **Settings**.

The in-TUI file manager follows `yazi`'s model: built-in minimal pane plus optional external picker (`yazi`, `ranger`, `nnn`, `fzf`).

### 7.6 Local IPC

- JSON-RPC 2.0, newline-delimited JSON, over a Unix domain socket (`$XDG_RUNTIME_DIR/arc/arcd.sock`, mode 0600) or a Windows named pipe (ACL: current user SID only). **Never TCP.**
- Handshake: client sends its version; daemon replies with its version and capability list. Mismatch → client offers to restart the daemon.
- Auto-start: first `arc` run spawns `arcd` detached if no socket answers. Stale socket file → verify no process answers, then remove.
- Single-instance lock on the data dir.
- Events are JSON-RPC notifications with sequence numbers.

---

## 8. Waiting Room: games while files move

### 8.1 Games

| Game                              | Notes                                                                                                                                                 |
| --------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Dino Dash** (Chrome-dino style) | Jump, duck, increasing speed, cacti and flying obstacles. Draw original sprites (half-block ▀▄ cells, truecolor with 256-colour and ASCII fallbacks). |
| **Snake**                         | Grid, wrap option, speed ramp.                                                                                                                        |
| Plugin API                        | `Game { id, init(seed), step(state, input, dtMs), render(state, canvas), score(state) }`. Later: Tetris, 2048, Minesweeper.                           |

### 8.2 Design

- **Pure, deterministic core.** `step` is a pure function with a seeded PRNG and a fixed 60 Hz timestep. Same seed + same input log = same result. This makes games testable and replayable.
- **Renderer separate.** A `Canvas` cell buffer with diff output. Draw at 30 FPS. Pause drawing when the terminal is hidden or too small.
- **Isolation.** Games run only in the client. The daemon never waits for the client. If the client is slow, frames drop; transfers do not.
- **Budget.** Game + UI ≤ 5% of one core (target). Auto-lower to 15 FPS when `SSH_CONNECTION` is set.
- **Input.** Plain terminals send no key-up. Dino "duck" = toggle or timed hold (auto-release after 250 ms of silence). Use the Kitty keyboard protocol for true key events where Ink reports support.
- **Pause rules.** Auto-pause when an offer arrives, an error occurs, or the terminal resizes below minimum. `p` pauses. `Esc` opens the menu. `Ctrl+C` asks: "Quit UI (transfer continues)" or "Cancel transfer".
- **Completion.** When a transfer completes the game freezes, shows "Transfer complete" and the score. Enter returns to the summary.
- **Persistence.** High scores in the data dir. `--seed` for tests. `--no-games` and a reduce-motion setting turn it all off.
- **Sender waiting.** The Waiting Room also appears while the sender waits for the receiver to accept.

### 8.3 Implementation spike (Phase 0)

Measure Ink at 30 FPS drawing an 80×24 truecolor canvas: CPU, flicker, memory. If a single `<Text>` per frame is too costly, switch to an imperative region writer with synchronized-output escape sequences. Decide in an ADR before Phase 6.

---

## 9. Benchmark laboratory

### 9.1 Method

- Fixed workloads: 1 × 10 GiB, 1 × 1 GiB, 100,000 × 4 KiB, mixed tree (real-world-like).
- Cold and warm page cache runs. Disk-to-disk (not `/dev/zero`). Random data so no dedup shortcut.
- ≥ 10 runs per cell. Report median, p95, min/max. Record CPU %, RSS, hash time share.
- Versions recorded: Arc, iroh, iroh-blobs, noq, OS, kernel, NIC, Wi-Fi standard, disk model.
- Raw data committed under `docs/benchmarks/<date>/`. Charts generated from it.
- Never present a result as a general claim. Always show the environment.

### 9.2 Scenario matrix

| Scenario                        | How                                                         | Purpose                         |
| ------------------------------- | ----------------------------------------------------------- | ------------------------------- |
| Same LAN, wired 1 GbE / 2.5 GbE | Real hardware                                               | Baseline                        |
| Same LAN, Wi-Fi 6               | Real hardware                                               | The case from iroh issue #4286  |
| LAN, internet cable pulled      | Real hardware                                               | Offline mode                    |
| Two isolated networks           | Cloud VMs / two homes                                       | WAN direct                      |
| Restrictive NAT                 | `netns` + nftables                                          | Fallback behaviour              |
| Forced relay                    | `--force-relay`                                             | Relay baseline                  |
| Loss / latency / jitter         | `tc netem` (0.1–5% loss, 5–300 ms RTT)                      | Resilience                      |
| Direct-vs-relay rate            | Many real-world pairs, opt-in telemetry-free manual reports | Replace the old "90%" with data |

### 9.3 Baselines to beat or match

`iperf3` (ceiling), `scp`/`rsync`, `croc`, LocalSend, `sendme`/`dumbpipe`, `magic-wormhole` (Rust or Python), Syncthing (initial sync). Use latest releases at test time. Record their versions.

### 9.4 Regression guard

Micro-benchmarks (`divan` or `criterion`) for hashing, framing, write queue, manifest build. CI fails a PR on a >10% regression against the stored baseline on the same runner class.

---

## 10. Testing strategy

### 10.1 Layers

| Layer                    | Tools                                                                                                              | Scope                                                                                                       |
| ------------------------ | ------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------- |
| Unit                     | `cargo nextest`                                                                                                    | Every crate. Key derivation, signing, path sanitising, policy engine, state machines.                       |
| Property                 | `proptest`                                                                                                         | Round-trips (postcard, JSON-RPC), path normalisation, resume bitfield algebra, manifest ordering.           |
| Fuzz                     | `cargo-fuzz` (nightly CI, ≥ 1 h per target per week)                                                               | Wire parser, IPC parser, manifest parser, filename sanitiser, ticket parser, CPace messages.                |
| Deterministic simulation | `turmoil` + fake `Transport`/`Fs`/`Clock`                                                                          | Offer lifecycle, retries, outbox, crash/restart, partitions. Seed printed on failure; replay with the seed. |
| Concurrency              | `loom`, `shuttle`                                                                                                  | Scheduler, write queue, cancellation, bitfield persistence.                                                 |
| Integration              | Docker Compose + Linux `netns` + `tc netem` + nftables (`NET_ADMIN`)                                               | Real iroh over LAN, NAT, relay-only, loss/latency.                                                          |
| Fault injection          | `kill -9`, tmpfs with tiny quota, loop-mounted small FS, read-only mounts, `dmsetup` error targets (Linux)         | Crash, disk full, I/O error.                                                                                |
| Platform                 | GitHub matrix: ubuntu, macos-14 (arm), macos-13 (x64), windows                                                     | Paths, notifications, IPC, packaging.                                                                       |
| TUI end-to-end           | `node-pty` + `@xterm/headless` (screen assertions), `ink-testing-library`                                          | Screens, keys, resize, paste. Verify tool versions.                                                         |
| Game determinism         | Vitest                                                                                                             | Seed + recorded input = identical state hash.                                                               |
| npm package              | `npm pack --ignore-scripts`, install in clean containers per OS/arch, run `arc --version`                          | Packaging.                                                                                                  |
| Soak                     | 24 h loop of mixed transfers with random kills                                                                     | Leaks, FD growth, state corruption.                                                                         |
| Performance              | §9                                                                                                                 | Regressions.                                                                                                |
| Security                 | `cargo-audit`, `cargo-deny`, `npm audit signatures`, semgrep, manual pairing review                                | §13.                                                                                                        |
| Coverage / mutation      | `cargo-llvm-cov` (≥ 85% lines on `arc-core`, `arc-proto`, `arc-fsx`), `cargo-mutants` on state machines and policy | Test quality.                                                                                               |

### 10.2 Test rules

1. Every row in the catalog below has an automated test or a written reason it cannot (for example, needs real hardware). Track by ID.
2. Every bug fix adds a regression test with the bug number in its name.
3. Failing simulation tests print the seed. CI keeps the seed in the artifact.
4. No test sleeps for a fixed time; use the fake clock or explicit events.
5. Integration tests run each scenario three times; one failure in three is a failure.
6. A test file in the catalog is named `e_<ID>_*`.

### 10.3 Edge-case catalog

Format: **ID | case | expected result**. Layer in brackets: [U] unit, [P] property, [F] fuzz, [S] simulation, [I] integration, [E] TUI end-to-end, [M] manual or hardware.

#### A. Protocol and parsing (all [F]/[P]/[U])

| ID  | Case                                                          | Expected                                            |
| --- | ------------------------------------------------------------- | --------------------------------------------------- |
| A01 | Empty message, 1-byte message, truncated frame                | Reject, close stream, no panic                      |
| A02 | Length prefix larger than cap (e.g. 4 GiB)                    | Reject before allocating                            |
| A03 | Valid length, garbage body                                    | Reject; peer penalised                              |
| A04 | Unknown message tag / unknown capability bit                  | Ignore unknown caps; reject unknown tags cleanly    |
| A05 | Unknown ALPN version                                          | Clear "incompatible version" error on both sides    |
| A06 | Duplicate `Offer` id                                          | Dropped, no second prompt                           |
| A07 | `OfferReply` for unknown or expired id                        | Ignored and logged                                  |
| A08 | Strings with NUL, control chars, bidi overrides, 1 MB length  | Capped, escaped for display (see §13.3)             |
| A09 | Manifest with 10 million entries                              | Rejected at configured cap before memory growth     |
| A10 | Manifest with duplicate paths                                 | Rejected                                            |
| A11 | Manifest hash does not match root hash                        | Reject offer                                        |
| A12 | Message order violation (data before accept)                  | Close stream                                        |
| A13 | Slowloris: peer sends 1 byte per second                       | Timeout per message and per connection              |
| A14 | Oversized note or name                                        | Truncate for display, keep original out of terminal |
| A15 | Round-trip all messages with random values                    | Identical after encode/decode                       |
| A16 | Ticket with bad checksum, wrong length, wrong prefix, expired | Specific error, no panic                            |

#### B. Sender filesystem

| ID  | Case                                                 | Expected                                                                        |
| --- | ---------------------------------------------------- | ------------------------------------------------------------------------------- |
| B01 | Path does not exist                                  | Clear error, exit 2                                                             |
| B02 | Empty file (0 bytes)                                 | Transfers, verifies, creates empty file                                         |
| B03 | Empty folder                                         | Preserved (as manifest dir entry) or reported; documented choice                |
| B04 | 0-file selection                                     | Refuse                                                                          |
| B05 | File larger than 4 GiB, 2^32 and 2^63-adjacent sizes | Correct size handling (no 32-bit overflow)                                      |
| B06 | Sparse file                                          | Transfer correctly; size reported as apparent size; optional sparse-aware later |
| B07 | Symlink to file / folder / outside root / loop       | Default: do not follow; list as skipped. Option `--follow` with loop detection  |
| B08 | Hard links                                           | Treated as separate files (dedup by hash)                                       |
| B09 | Special files (FIFO, socket, device)                 | Skipped with warning; never opened (FIFO would block)                           |
| B10 | Unreadable file (permission)                         | Skipped with reason, or fail-fast with `--strict`; never zero-filled            |
| B11 | File changes while hashing                           | Detect (size/mtime/inode before vs after); rehash or fail with message          |
| B12 | File changes while being served                      | Stop serving stale hash; tell receivers; prompt to re-share                     |
| B13 | File deleted while sharing                           | Offer marked unavailable; receivers get a clear error                           |
| B14 | File on unmounted / disconnected drive mid-transfer  | Hard failure after retries; resumable later                                     |
| B15 | Disk read error (EIO)                                | Retry with backoff, then fail; never skip silently                              |
| B16 | Names with spaces, quotes, `;`, `$`, newline, emoji  | Round-trip exactly                                                              |
| B17 | Non-UTF-8 names (Linux)                              | Preserved or escaped reversibly; documented                                     |
| B18 | NFC vs NFD names (macOS ↔ Linux)                     | Arrive with identical bytes or deterministic normalised form; no duplicates     |
| B19 | 255-byte name, 4096-byte path, Windows 260 limit     | Long-path support or clear error                                                |
| B20 | 1,000,000 small files                                | Streams manifest; bounded memory; progress stays responsive                     |
| B21 | Deep nesting (500 levels)                            | Works or clear limit error                                                      |
| B22 | `.arcignore` with negation, comments, CRLF           | Matches documented gitignore-style rules                                        |
| B23 | Share path is the root `/` or home dir               | Confirm prompt; never silent                                                    |
| B24 | Case-differing names on source (`A.txt`, `a.txt`)    | Preserved in manifest                                                           |
| B25 | Network filesystem source (NFS/SMB) with slow stat   | No UI freeze; scan is async                                                     |

#### C. Receiver filesystem

| ID  | Case                                                                | Expected                                                                                     |
| --- | ------------------------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| C01 | Path traversal in manifest (`../x`, `/etc/x`, `C:\x`, `\\server\x`) | Reject offer                                                                                 |
| C02 | Windows reserved names (`CON`, `NUL`, `COM1`, trailing dot/space)   | Rename deterministically, tell user                                                          |
| C03 | Names illegal on receiver but legal on sender (`:`, `?`, `*`, `     | `)                                                                                           | Sanitise with documented mapping; keep a map in history |
| C04 | Case-insensitive collisions (`A.txt` vs `a.txt` on macOS/Windows)   | Deterministic suffix; never overwrite                                                        |
| C05 | Unicode-normalisation collisions                                    | Same as C04                                                                                  |
| C06 | Destination file already exists                                     | Policy: ask / keep both (`name (1)`) / skip / replace. Default: keep both                    |
| C07 | Destination is read-only                                            | Fail before download starts                                                                  |
| C08 | Destination disk full at start                                      | Refuse accept with exact numbers                                                             |
| C09 | Disk fills during transfer                                          | Pause, keep partial, notify, resume after space freed                                        |
| C10 | Destination quota exceeded                                          | Same as C09                                                                                  |
| C11 | Partial file left from earlier run                                  | Resume by hash match; unrelated partials untouched                                           |
| C12 | `.arc-tmp` on a different volume than destination                   | Create temp on destination volume; if impossible fall back to copy+fsync+rename with warning |
| C13 | Kill -9 between last write and rename                               | Next start: complete verification, then rename; no half file at final path                   |
| C14 | Kill -9 between rename and history write                            | History reconciled from disk on start                                                        |
| C15 | Destination on FAT32 (4 GiB limit) / exFAT                          | Detect, refuse with explanation                                                              |
| C16 | Destination on network share that drops                             | Retry, then fail resumable                                                                   |
| C17 | Destination removed (USB unplugged) mid-transfer                    | Pause, notify, resume on return                                                              |
| C18 | Symlink planted at destination path                                 | Never follow into outside dirs; use `O_NOFOLLOW`/equivalent and create new                   |
| C19 | Quarantine marker applied                                           | xattr / Zone.Identifier present unless contact fully trusted                                 |
| C20 | Permissions of created files                                        | 0600 default or umask-respecting; documented                                                 |
| C21 | File timestamps                                                     | mtime preserved when enabled; never set to the future                                        |
| C22 | Executable bit                                                      | Dropped by default on receive                                                                |

#### D. Transfer lifecycle and resume

| ID  | Case                                                                   | Expected                                                     |
| --- | ---------------------------------------------------------------------- | ------------------------------------------------------------ |
| D01 | Kill sender at 1%, 50%, 99%, 100%                                      | Receiver resumes; no verified chunk re-sent                  |
| D02 | Kill receiver at same points                                           | Resume on restart; no re-hash of verified ranges             |
| D03 | Kill both                                                              | Both resume                                                  |
| D04 | Power loss during write (simulate with `dmsetup` / torn writes in sim) | Resume state never claims unwritten ranges as verified       |
| D05 | Corrupt one byte in partial file on disk, then resume                  | Detected by verify; range refetched                          |
| D06 | Flip a byte in flight (test proxy)                                     | Chunk rejected, refetched, peer not blamed unless repeated   |
| D07 | Sender serves wrong data for a range                                   | Reject; abort after threshold; report                        |
| D08 | Two receivers download same share concurrently                         | Both succeed; sender CPU/disk bounded                        |
| D09 | Same receiver starts the same offer twice                              | Second attaches to the first                                 |
| D10 | Cancel from sender / receiver / both at once                           | Single terminal state; temp files removed or kept per policy |
| D11 | Cancel during verify / rename                                          | Atomic: either complete or untouched                         |
| D12 | Pause and resume with `arc` closed                                     | Daemon pauses; state preserved                               |
| D13 | Resume after sender's file changed                                     | Reject with "source changed"; offer fresh transfer           |
| D14 | Resume after 30 days                                                   | Works if offer and source still valid, else clear message    |
| D15 | Transfer with 100 files, one fails verification                        | That file fails; others complete; summary lists failure      |
| D16 | Zero-length file inside a folder                                       | Created                                                      |
| D17 | Same content, different names (dedup)                                  | Content transferred once, written per path                   |
| D18 | Receiver already has the file (same hash)                              | No network transfer; copy/reflink locally                    |
| D19 | Progress never exceeds 100%, never goes backwards after resume         | Invariant test                                               |
| D20 | ETA with stalled link                                                  | Shows "stalled", not infinity or negative                    |

#### E. Network

| ID  | Case                                                         | Expected                                                                    |
| --- | ------------------------------------------------------------ | --------------------------------------------------------------------------- |
| E01 | LAN only, no internet                                        | Works with relay disabled                                                   |
| E02 | LAN with VLAN isolation (mDNS blocked)                       | Manual ticket works; `arc doctor` explains                                  |
| E03 | Direct blocked by firewall                                   | Relay fallback; UI shows "relay"; upgrades when direct opens                |
| E04 | Symmetric NAT both sides                                     | Relay path works; transfer completes                                        |
| E05 | Relay unreachable and direct impossible                      | Clear failure, retry policy, no hang                                        |
| E06 | Wi-Fi → Ethernet switch mid-transfer                         | Continues via multipath or reconnects and resumes                           |
| E07 | Wi-Fi → cellular hotspot switch                              | Same                                                                        |
| E08 | IP address change (DHCP renew)                               | Same                                                                        |
| E09 | Laptop sleeps 10 min mid-transfer                            | Resumes on wake; no corruption                                              |
| E10 | VPN turned on/off mid-transfer                               | Reconnect; resume                                                           |
| E11 | IPv6-only / IPv4-only / dual stack                           | All work                                                                    |
| E12 | 5% loss, 300 ms RTT, 10 Mbps                                 | Completes; throughput within a recorded envelope                            |
| E13 | 100% blackhole for 60 s then recovery                        | Resumes without user action                                                 |
| E14 | Packet reordering and duplication                            | Completes, verified                                                         |
| E15 | MTU 1280 path                                                | Completes                                                                   |
| E16 | Captive portal / proxy that breaks UDP                       | Detected by doctor; relay over HTTPS works                                  |
| E17 | Clock skew of ±1 h between peers                             | Offers and tickets still validate (use coarse TTL + monotonic local timers) |
| E18 | 1000 mDNS peers in a conference LAN                          | Discovery bounded; UI list capped and paged                                 |
| E19 | Multiple interfaces (Wi-Fi + Ethernet + Docker bridge + VPN) | Best path chosen; virtual interfaces do not break discovery                 |
| E20 | `--lan-only` with no LAN peer                                | Fails fast with explanation; never touches relay                            |
| E21 | `--force-relay`                                              | Peer never learns your direct IP (verify with packet capture)               |
| E22 | Peer dials with wrong key (impersonation attempt)            | Connection fails authentication                                             |
| E23 | Port scan / random UDP at the endpoint port                  | No crash, no response beyond QUIC rules                                     |

#### F. Concurrency and races

| ID  | Case                                                       | Expected                                            |
| --- | ---------------------------------------------------------- | --------------------------------------------------- |
| F01 | Offer arrives while another is being answered              | Both tracked independently                          |
| F02 | Accept on TUI and desktop notification at the same instant | One accepted, second ignored                        |
| F03 | Accept after sender cancelled                              | "No longer available"                               |
| F04 | Accept at the exact TTL expiry                             | Deterministic outcome (expired wins), message clear |
| F05 | Revoke contact during transfer                             | Transfer aborted; keys purged                       |
| F06 | Two daemons start at once                                  | One wins the lock; other exits with message         |
| F07 | 100 concurrent small transfers                             | Bounded memory and FDs                              |
| F08 | Config edited by two clients at once                       | Last-writer wins with version check; no torn file   |
| F09 | Event bus overflow with slow client                        | Progress dropped; state events retained             |
| F10 | Shutdown during active transfers                           | Graceful: persist state, close, restart resumes     |
| F11 | Panic in one transfer task                                 | Isolated; others continue; daemon stays up          |
| F12 | Task cancellation at every await point (shuttle)           | No leaked temp files, no stuck state                |
| F13 | Hash pool saturated while network idle                     | Backpressure; no deadlock                           |
| F14 | Write queue full and network stalled                       | No deadlock; recovers                               |
| F15 | FD exhaustion                                              | Clear error; existing transfers unaffected          |

#### G. Identity, trust, pairing

| ID  | Case                                        | Expected                                                        |
| --- | ------------------------------------------- | --------------------------------------------------------------- |
| G01 | Wrong pairing code                          | Fails; counts toward the 5-try limit                            |
| G02 | Code reused                                 | Rejected                                                        |
| G03 | Code expired                                | Rejected                                                        |
| G04 | MITM with attacker guessing                 | One guess per attempt (CPace property test)                     |
| G05 | Two devices pair with the same code at once | Only one succeeds                                               |
| G06 | Same display name, different keys           | Distinct contacts with different fingerprints; UI disambiguates |
| G07 | Contact changes display name                | Fingerprint unchanged; user sees the change                     |
| G08 | New device added to a known identity        | Verified by signature; user notified of "new device"            |
| G09 | Forged device record (bad signature)        | Rejected                                                        |
| G10 | Revoked identity tries to send              | Dropped silently; logged                                        |
| G11 | Key file missing, corrupt, wrong mode       | Refuse to start with fix instructions                           |
| G12 | Keyring locked / unavailable (headless)     | Passphrase flow or clear error                                  |
| G13 | Backup/restore of identity                  | Documented and tested; old devices still trusted                |
| G14 | Lost device                                 | Revocation of one device without revoking the identity          |
| G15 | SAS mismatch                                | Pairing aborts; no contact saved                                |

#### H. Offers, notifications, acceptance

| ID  | Case                                                          | Expected                                                              |
| --- | ------------------------------------------------------------- | --------------------------------------------------------------------- |
| H01 | Offer to a contact that is offline                            | Queued; delivered on return; expires at TTL                           |
| H02 | Offer to a contact with the daemon not installed              | Delivered only when their `arc` runs; UI warns sender                 |
| H03 | Notification daemon missing (Linux, no D-Bus)                 | Falls back to terminal bell and TUI banner; no crash                  |
| H04 | Do-not-disturb / Focus mode on                                | Notification suppressed by OS; TUI and next-open banner still show it |
| H05 | Notification permission denied (macOS/Windows)                | Detected; guide user; fall back                                       |
| H06 | Notification buttons unsupported                              | Click-to-open path works                                              |
| H07 | Click on non-button banner                                    | Opens details, never accepts                                          |
| H08 | Offer spam (1000 offers/min from a stranger)                  | Rate-limited; UI stays responsive; user can block in one key          |
| H09 | Offer with 10,000 names                                       | Summary caps at 5; manifest fetched lazily                            |
| H10 | Filename with ANSI escape sequences                           | Printed escaped; terminal state unchanged                             |
| H11 | Filename containing U+202E so `gpj.exe` displays as `exe.jpg` | Shown with a visible escape marker                                    |
| H12 | Auto-accept rule with size cap                                | Over cap → falls to ask                                               |
| H13 | Auto-accept and disk nearly full                              | Refuses; notifies                                                     |
| H14 | Decline with reason                                           | Sender sees the reason                                                |
| H15 | Receiver accepts a subset; sender removes one file meanwhile  | Missing file reported; others complete                                |
| H16 | Quiet hours                                                   | No sound; offer waits in the inbox                                    |
| H17 | Push hook failure (ntfy down)                                 | Retried with cap; never blocks core flow                              |
| H18 | Push payload privacy                                          | No names unless the user enabled it                                   |
| H19 | Two accounts on one machine                                   | Separate sockets, data dirs, notifications                            |
| H20 | Offer arrives while the game is running                       | Game pauses; banner takes focus; resume after                         |

#### I. Daemon, IPC, CLI

| ID  | Case                                                | Expected                                                             |
| --- | --------------------------------------------------- | -------------------------------------------------------------------- |
| I01 | Socket exists but daemon dead                       | Cleaned, restarted                                                   |
| I02 | Socket owned by another user                        | Refuse; message                                                      |
| I03 | Client and daemon version mismatch                  | Handshake error; offer restart                                       |
| I04 | Malformed JSON-RPC from a local process             | Error reply; connection closed after threshold                       |
| I05 | Huge IPC message                                    | Capped                                                               |
| I06 | Daemon crash during client session                  | Client reconnects, replays events from cursor                        |
| I07 | Two clients (TUI + CLI) at once                     | Both receive events                                                  |
| I08 | `arc send` with stdout piped                        | Plain lines, no escape codes                                         |
| I09 | `--json` stream schema stability                    | Snapshot test per release                                            |
| I10 | SIGINT / SIGTERM / SIGHUP / SIGPIPE in CLI          | Defined exit code; transfer continues in the daemon unless cancelled |
| I11 | Windows Ctrl+C and Ctrl+Break                       | Same                                                                 |
| I12 | Run as root / Administrator                         | Warn; refuse to write into system directories by default             |
| I13 | Read-only home dir / missing `$HOME` / odd `$XDG_*` | Fallback dirs; clear errors                                          |
| I14 | Data dir on a network home (NFS) with no locking    | Detect; warn                                                         |
| I15 | Upgrade daemon while transfers run                  | Drain, persist, restart, resume                                      |
| I16 | Downgrade to older version with newer DB schema     | Refuse with message; never corrupt                                   |
| I17 | Config file with unknown keys / wrong types         | Warn, ignore unknown, reject wrong types                             |
| I18 | Locale and encoding (Turkish İ, CJK, RTL)           | Correct display and sorting                                          |

#### J. TUI and games

| ID  | Case                                                    | Expected                                                                         |
| --- | ------------------------------------------------------- | -------------------------------------------------------------------------------- |
| J01 | Terminal 20×5 / 40×10 / 300×100                         | Minimum-size message or adaptive layout; no crash                                |
| J02 | Resize every frame for 10 s                             | No flicker storm; no crash                                                       |
| J03 | No colour / 16 / 256 / truecolor                        | All render legibly                                                               |
| J04 | No Unicode (Linux console, `TERM=linux`)                | ASCII fallback for blocks and QR                                                 |
| J05 | Windows Terminal, conhost, PowerShell, Git Bash, WSL    | Works or clear message                                                           |
| J06 | tmux / screen / zellij                                  | Works; synchronized output safe                                                  |
| J07 | SSH with 200 ms latency                                 | Frame rate auto-lowers; input remains responsive                                 |
| J08 | Paste of a 1 MB string into an input                    | Bracketed paste handled; no freeze                                               |
| J09 | Terminal closed (SIGHUP)                                | Daemon keeps transferring                                                        |
| J10 | Crash inside TUI                                        | Terminal restored (cursor, raw mode, alt screen)                                 |
| J11 | Screen reader / reduce-motion                           | Plain mode available                                                             |
| J12 | Dino: same seed, same inputs                            | Same state hash at every frame                                                   |
| J13 | Dino: jump at frame 0, hold duck without key-up         | No stuck states; timed release works                                             |
| J14 | Dino: speed cap and obstacle fairness (always passable) | Property test: every generated obstacle sequence is survivable with legal inputs |
| J15 | Snake: reverse into self, rapid double key, wall wrap   | Correct rules; no instant death from buffered keys                               |
| J16 | Snake: board full                                       | Win state                                                                        |
| J17 | Game CPU use                                            | ≤ 5% of one core at 30 FPS on CI runner class                                    |
| J18 | Game running, transfer completes                        | Freeze + banner                                                                  |
| J19 | Game running, transfer fails                            | Freeze + error + retry key                                                       |
| J20 | Game running, client quits                              | Transfer continues in the daemon                                                 |
| J21 | Offer or error arrives                                  | Game pauses                                                                      |
| J22 | High-score file corrupt / read-only                     | Ignore with warning                                                              |

#### K. Packaging and platform

| ID  | Case                                          | Expected                                                        |
| --- | --------------------------------------------- | --------------------------------------------------------------- |
| K01 | `npm i -g arc-share` on each OS/arch/libc     | `arc --version` works                                           |
| K02 | Install with `--ignore-scripts`               | Works (no install scripts exist)                                |
| K03 | Install with `--omit=optional`                | Clear error: platform binary missing                            |
| K04 | Alpine (musl) / Debian (glibc) / old glibc    | Correct variant selected or clear message                       |
| K05 | Node 20 / 22 / 24 / newest                    | 22+ works; older fails with a clear message                     |
| K06 | `npx arc-share` cold cache                    | Works                                                           |
| K07 | Corporate proxy / offline npm mirror          | Works with mirrored optional packages                           |
| K08 | Package contents audit                        | No source maps with secrets, no test keys, correct files list   |
| K09 | Provenance and signature verification         | `npm audit signatures` passes                                   |
| K10 | macOS Gatekeeper / quarantine on the binary   | Signed + notarised binary runs                                  |
| K11 | Windows SmartScreen / AV false positive       | Signed binary; document                                         |
| K12 | Binary integrity                              | Checksums published; reproducible build check                   |
| K13 | Running two different versions side by side   | Separate sockets or clear conflict message                      |
| K14 | Uninstall                                     | `arc daemon uninstall` removes service, socket, optionally data |
| K15 | ARM Linux (Raspberry Pi)                      | Works                                                           |
| K16 | Docker image run (non-root, read-only rootfs) | Works with mounted volume                                       |

#### L. Resource exhaustion and abuse

| ID  | Case                                         | Expected                                      |
| --- | -------------------------------------------- | --------------------------------------------- |
| L01 | Peer opens 10,000 streams                    | Per-peer stream cap                           |
| L02 | Peer sends endless manifest                  | Cap, close, penalise                          |
| L03 | Peer requests the same range repeatedly      | Rate-limited                                  |
| L04 | Memory under 100 concurrent 10 GiB transfers | Within budget; no OOM                         |
| L05 | History DB growth over a year                | Retention (200 transfers or 90 days) enforced |
| L06 | Log file growth                              | Rotated, size-capped                          |
| L07 | Temp dir leaks after 1000 failed transfers   | Cleaned by janitor on start and daily         |
| L08 | Relay abuse (self-hosted)                    | Relay config limits documented                |
| L09 | Decompression or archive bombs               | N/A (no auto-extract); keep it that way       |
| L10 | Pending-offer store growth                   | Capped at 20 total; oldest expired first      |

---

## 11. Roadmap

Sizes are relative effort for one developer: S ≈ days, M ≈ 1–3 weeks, L ≈ 3–6 weeks. Labels: **MVP**, **Planned**, **Experimental**, **Research**, **Optional**, **Deferred**.

Order logic: prove the risky parts first (speed, packaging, notifications), then build the product on top.

### Phase 0 — Foundations and spikes [MVP] (M)

Deliver:

- Monorepo, CI skeleton, Docker dev loop, lint/format/deny/audit jobs.
- Spike 1: iroh 1.x + iroh-blobs 0.104 transfer between two machines. Measure LAN throughput against `iperf3`. Try BBR and CUBIC. Record in `docs/benchmarks/`.
- Spike 2: hello-world `arcd` binary shipped through `optionalDependencies` platform packages, published to a test scope with trusted publishing. Install on all 8 targets.
- Spike 3: Ink 7 canvas at 30 FPS (CPU, flicker) in Windows Terminal, iTerm2, GNOME Terminal, tmux, SSH.
- Spike 4: desktop notification with buttons on Linux, Windows, macOS (helper app).
- Spike 5: `cpace` crate builds, passes its own tests, is installable from crates.io (verify; the GitHub repo showed no releases).

Exit: ADRs for data plane, game rendering, macOS notifier, PAKE crate, npm names. Tests: K01–K03 (spike level).

### Phase 1 — Core engine, LAN, CLI [MVP] (L)

Deliver: `arc-core` traits, `arc-transport-iroh` (mDNS, ticket), `arcd` skeleton + IPC, `arc send` / `arc get` / `arc recv` plain CLI, `arc doctor` (basic).

Done when: two laptops on one Wi-Fi with no internet send a 1 GiB file with zero config; result verifies.
Tests: A01–A05, A15–A16, B01–B05, E01, I01–I10, F06.

### Phase 2 — Reliable transfer and speed gate [MVP] (L)

Deliver: bao-verified streaming, resume state in `redb`, atomic publish, `.arc-tmp`, preallocation, sender drift detection, `arc verify`, bounded pipelines (§3.1–3.5), telemetry (route, RTT, throughput), many-small-files path, benchmark harness v1.

**Gate G1** (§3.9): decide `blobs` vs `stripe`. If `stripe`, build it in this phase for the failing classes.

Done when: kill -9 at any point resumes with no re-transfer of verified ranges; G1 targets met or ADR explains why not.
Tests: B06–B25, C01–C22, D01–D20, F07, F11–F15, L04, L07; fuzz A-series for ≥ 24 h total; shuttle/loom suites green.

### Phase 3 — Go global [MVP] (M)

Deliver: hybrid mode, relay fallback, path info API, `--lan-only`, `--force-relay`, full `arc doctor`, self-host relay compose, netns/netem integration harness in CI.

Done when: a transfer between a home network and a different network succeeds, and the UI reports direct vs relay correctly, including the upgrade from relay to direct.
Tests: E02–E23.

### Phase 4 — Identity, trust, offers, notifications [MVP] (L)

Deliver: identity/device keys, CPace pairing + SAS, contacts, revocation, trust modes, policy engine, offer lifecycle, outbox, persisted offers, notifier adapters (Linux, Windows, macOS helper), daemon install/uninstall, push hook (optional), quarantine marking, terminal-injection escaping.

Done when: pair once; later `arc send x --to dj-7F3A` shows a notification on the other machine; accepting there starts the transfer; revoking blocks future offers.
Tests: G01–G15, H01–H19, F01–F05, C19, A08, A14, B16–B18, simulation suite for the offer state machine (all transitions, crash at every step).

### Phase 5 — npm package, TUI and CLI dual mode [MVP] (L)

Deliver: Ink 7 TUI (all screens in §7.5), CLI polish (`--json`, exit codes, completions), platform packages, release pipeline, in-TUI file manager, history, QR code in terminal.

Done when: `npx arc-share` works on a clean machine of each OS and runs a send/receive end to end in TUI and CLI modes.
Tests: J01–J11, K01–K16, I03, I07, I09, I11, I13, E-series TUI scenarios via node-pty.

### Phase 6 — Waiting Room (games) [Planned] (M)

Deliver: Dino Dash, Snake, game plugin API, pause/resume rules, high scores, CPU budget, SSH-aware FPS.

Done when: a game runs during a real 5 GB transfer; transfer speed is within 2% of the same transfer with no game; offers pause the game.
Tests: J12–J22, H20.

### Phase 7 — Benchmark lab and tuning [Planned] (M)

Deliver: `arc benchmark`, full matrix (§9), public report with raw data, tuned defaults (streams, windows, congestion controller, buffer sizes), PGO build, `cargo-bloat` and image-size pass.

Done when: report published with versions and environment; no claim without a row of data.

### Phase 8 — Advanced sharing [Planned] (M)

Deliver: browsable folder manifests, selective download, content-addressed dedup surfaced in UI, `.arcignore`, `arc watch` / live shares, bandwidth throttling, transfer notes.

Tests: B20–B25, D17–D18, H15.

### Phase 9 — Flutter GUI and mobile [Deferred] (L)

`crates/ffi` or IPC over a local socket, desktop first, then Android, then iOS (needs macOS + Xcode). Mobile push wake-up lives here.

### Phase 10 — Security hardening and release [MVP for 1.0] (M)

Deliver: independent review of pairing and notification flows, fuzz campaigns (≥ 100 h total, corpus committed), `cargo-vet`, SBOM (CycloneDX), signing and notarisation, reproducible-build check, key-rotation policy, threat-model doc, docs and release QA, 24 h soak.

Done when: no open high-severity findings; all catalog rows pass or have a written exception.

---

## 12. Dev environment and CI

### 12.1 Contributor loop (no local Rust)

Keep the Docker dev setup from the old plans (`Dockerfile.dev`, named volumes for the cargo registry and `target/`). Add a Node service for the TypeScript packages. Commands:

```
docker compose run --rm dev cargo nextest run
docker compose run --rm dev cargo clippy --all-targets -- -D warnings
docker compose run --rm node npm test
```

Network scenario tests need `--cap-add NET_ADMIN` and a Linux host or VM. macOS and Windows run the cross-platform subset natively.

Honest limits: Docker covers the Rust core, CLI, daemon, relay and Node packages. Flutter mobile builds need native SDKs, and iOS needs Xcode on macOS.

### 12.2 Production images

Keep the multi-stage `cargo-chef` build with a static musl target for `arcd` and `arc-cli`. Add `mimalloc`. Use the official `n0computer/iroh-relay` image pinned to a stable 1.x tag; do not rebuild it. Expect the daemon binary at 15–30 MB; measure and record the real number.

### 12.3 CI jobs

| Job            | Runs                                                                                                   |
| -------------- | ------------------------------------------------------------------------------------------------------ |
| `lint`         | `cargo fmt --check`, `clippy -D warnings`, `eslint`, `tsc --noEmit`                                    |
| `test-rust`    | nextest on 4 OS/arch combos                                                                            |
| `test-node`    | vitest + TUI e2e on 3 OSes                                                                             |
| `sim`          | turmoil + shuttle + loom suites, 3 seeds minimum plus a nightly random-seed run                        |
| `integration`  | Docker/netns scenarios (E-series)                                                                      |
| `fuzz-nightly` | cargo-fuzz targets, time-boxed                                                                         |
| `bench`        | micro-benchmarks, regression guard                                                                     |
| `supply-chain` | `cargo-deny`, `cargo-audit`, `cargo-vet` (from Phase 10), `npm audit signatures`, lockfile diff review |
| `package`      | build all 8 targets, `npm pack --ignore-scripts`, install smoke test per target                        |
| `release`      | tag-triggered; trusted publishing + provenance; checksums; signing                                     |

Toolchain: Rust stable pinned in `rust-toolchain.toml` (edition 2024), MSRV policy documented. Node 22 LTS in CI plus the newest Node.

---

## 13. Security

### 13.1 Mechanisms

| Layer             | Mechanism                                                   | Library                                 |
| ----------------- | ----------------------------------------------------------- | --------------------------------------- |
| Transport         | QUIC + TLS 1.3, raw public keys as endpoint IDs             | iroh (noq + rustls)                     |
| First contact     | CPace (balanced PAKE) + optional SAS                        | `cpace` (audited), fallback `opaque-ke` |
| Identity          | Ed25519 identity key signs Ed25519 device keys              | `ed25519-dalek`                         |
| Content integrity | BLAKE3 / bao verified streaming                             | `blake3`, `bao-tree`                    |
| Keys at rest      | OS keyring; `age` passphrase file fallback                  | `keyring`, `age`                        |
| Local IPC         | Unix socket 0600 / named pipe ACL; no TCP                   | std / `tokio`                           |
| Received files    | Sanitised paths, atomic publish, quarantine marker, no exec | `arc-fsx`                               |
| Supply chain      | deny/audit/vet, provenance, no install scripts              | see §13.4                               |

### 13.2 Threat model

Protects against: passive observers; a malicious relay (sees ciphertext, cannot forge content); a pairing-code guesser (one guess per attempt); malicious senders (path traversal, name tricks, spam, resource exhaustion); other local users (IPC permissions).

Does not protect against: a compromised endpoint device; a user who accepts a malicious file and runs it; traffic-analysis of who talks to whom (relay and metadata); long-lived key compromise without rotation (policy decision in Phase 10).

### 13.3 Terminal and UI injection

Everything remote-controlled is untrusted text: file names, notes, display names, contact names. Before any print:

- Strip or escape C0/C1 control characters, ESC, OSC, CSI, and DEL.
- Make bidi controls (U+202A–U+202E, U+2066–U+2069) visible as escaped markers.
- Truncate by display width, not bytes.
- Show the fingerprint beside any display name.
- Same rule for notifications, logs, `--json` text fields (escaped, never raw terminal codes), and history.

Test with A08, H10, H11.

### 13.4 npm and release supply chain

- No `postinstall`, no network access at install time.
- Few runtime dependencies (Ink, React, a QR library, a small IPC client). Pin exact versions, commit the lockfile, review lockfile diffs.
- Publish with trusted publishing (OIDC) and provenance. Enable 2FA on the org. Restrict publish to the release workflow.
- Platform packages built from the same commit as the root; root pins their exact versions.
- Release artifacts: checksums, signatures (cosign or minisign), Apple notarisation, Windows code signing, SBOM.
- Rust: `cargo-deny` (licences, bans), `cargo-audit`, later `cargo-vet`. Review any `build.rs` additions.

---

## 14. Feature backlog

| Feature                                     | Label             | Notes                                                              |
| ------------------------------------------- | ----------------- | ------------------------------------------------------------------ |
| Browsable folder shares, selective download | Planned (Phase 8) | iroh-blobs collections / our manifest                              |
| `.arcignore`                                | Planned (Phase 8) | Gitignore-style                                                    |
| Live folder shares (`arc watch`)            | Experimental      | `notify` crate; new manifest hash per change                       |
| Bandwidth throttling                        | Planned           | Per transfer and global                                            |
| Short note on a transfer                    | Planned           | Part of `Offer`                                                    |
| Clipboard send                              | Optional          | Small special case of a transfer                                   |
| Multi-peer swarming                         | Research          | After single-peer is fast and stable                               |
| Encrypted offer mailbox + push wake-up      | Experimental      | Stores only the signed offer, never file data                      |
| Nearby-devices radar view                   | Optional          | Visual layer over mDNS                                             |
| Ping my other device                        | Optional          | Warpinator / KDE Connect idea                                      |
| NFC tap-to-pair (Android)                   | Deferred          |                                                                    |
| Signed introductions ("A vouches for B")    | Research          | Local only                                                         |
| More games (Tetris, 2048, Minesweeper)      | Optional          | Via game plugin API                                                |
| Global signed identity directory            | Deferred          | Via pkarr/DNS, only if first-contact discovery becomes a real need |
| Sparse-file aware transfer                  | Research          | See B06                                                            |

---

## 15. Open decisions (write an ADR for each before the named phase)

| ID  | Decision                                                                                                               | Before   | Notes                                                 |
| --- | ---------------------------------------------------------------------------------------------------------------------- | -------- | ----------------------------------------------------- |
| D1  | `blobs` vs `stripe` data plane                                                                                         | Phase 3  | Gate G1                                               |
| D2  | Congestion controller default                                                                                          | Phase 3  | Benchmark by path class; re-run each iroh upgrade     |
| D3  | Game rendering technique                                                                                               | Phase 6  | Spike result                                          |
| D4  | macOS notifier helper app: sign, notarise, ship inside platform package                                                | Phase 4  |                                                       |
| D5  | PAKE crate (`cpace` vs `opaque-ke`) and crate availability                                                             | Phase 4  |                                                       |
| D6  | npm package and command names; collision check                                                                         | Phase 0  |                                                       |
| D7  | Key rotation and recovery policy                                                                                       | Phase 10 | Also covers lost-device flow (G14)                    |
| D8  | Headless trust-store encryption story                                                                                  | Phase 4  |                                                       |
| D9  | `redb` major version: iroh-blobs' fs-store uses redb 2.6; the old plan pinned 4.1. Two majors can coexist but add size | Phase 1  | Verify current versions; prefer one major if possible |
| D10 | Minimum Node version policy (22 now)                                                                                   | Phase 5  |                                                       |
| D11 | Sparse files, empty directories, permissions-preserve defaults                                                         | Phase 2  | B03, B06, C20–C22                                     |
| D12 | Offer TTL and outbox defaults (24 h, backoff)                                                                          | Phase 4  |                                                       |

---

## Appendix A — Sharing with no network at all

Two devices still need some physical link first. Arc tries, in order, and stops at the first that works:

| #   | Method                                                        | Speed               | Notes                                                                                                                  |
| --- | ------------------------------------------------------------- | ------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| 1   | Direct wireless link (Wi-Fi Direct / Wi-Fi Aware / Multipeer) | Normal Wi-Fi        | No router. Platform APIs differ.                                                                                       |
| 2   | One device becomes a hotspot, the other joins                 | Normal Wi-Fi        | The pairing code can double as the hotspot password.                                                                   |
| 3   | USB cable (network-over-USB)                                  | Fast, most reliable |                                                                                                                        |
| 4   | Bluetooth                                                     | Slow                | Useful for discovery and tiny files. iroh 0.97+ supports custom transports, so a BLE transport is possible (Research). |
| 5   | USB drive / SD card                                           | Drive speed         | Always available. Arc can export an offer bundle with verification data and import it on the other side.               |

Once any link exists, everything else in this plan works unchanged.

---

## Appendix B — Verify before pinning

These items came from memory or secondary sources and need a quick check against the current crate or package page.

| Item                                                                                   | Check                                 |
| -------------------------------------------------------------------------------------- | ------------------------------------- |
| `iroh` 1.x exact version, `iroh-blobs` 0.104.x API, `iroh-mdns-address-lookup` version | docs.rs / crates.io                   |
| `blake3` mmap + rayon feature flag names                                               | docs.rs                               |
| iroh-blobs provider-side authorization hook (for `--approve`)                          | iroh-blobs docs                       |
| `cpace` (1Password) published on crates.io? version?                                   | crates.io (GitHub showed no releases) |
| `ts-rs` / `specta` current state for TS codegen                                        | crates.io                             |
| `notify-rust` action support per OS; Windows toast crate; macOS helper design          | Spike 4                               |
| `keyring` crate behaviour on headless Linux                                            | docs                                  |
| `node-pty`, `@xterm/headless`, `ink-testing-library` versions with Node 22+            | npm                                   |
| Ink 7 Kitty keyboard support and alternate-screen details                              | Ink release notes                     |
| Public relay policy for iroh 1.x (limits, availability)                                | docs.iroh.computer                    |
| `fast-apple-datapath` feature name and effect                                          | iroh Cargo features                   |
| npm names `arc-share`, scope `@arc-share`, command `arc`                               | npm registry                          |

---

## Appendix C — Sources used

- iroh 1.0 release post (2026-06-15): https://www.iroh.computer/blog/v1
- The road to iroh 1.0: https://www.iroh.computer/blog/the-road-to-iroh-1-0
- noq announcement (2026-03-19): https://www.iroh.computer/blog/noq-announcement
- iroh-blobs canary series, 0.104 (2026-10-28): https://iroh.computer/blog/iroh-blobs-canary-series
- irpc 1.0 (2026-11-10): https://iroh.computer/blog/irpc-1-0
- iroh-blobs README ("not production quality" note): https://github.com/n0-computer/iroh-blobs
- iroh issue #4286, LAN throughput and congestion control: https://github.com/n0-computer/iroh/issues/4286
- iroh JavaScript bindings: https://docs.iroh.computer/languages/javascript
- iroh local discovery (mDNS address lookup): https://docs.iroh.computer/connecting/local-discovery
- Iroh 1.0 discussion (GSO/GRO, io_uring remarks): https://news.ycombinator.com/item?id=48542480
- Ink 7.0 release notes: https://github.com/vadimdemedes/ink/releases
- OpenTUI runtime support: https://opentui.com/docs/getting-started/runtime-support
- napi-rs release model (platform packages, provenance): https://napi.rs/docs/deep-dive/release
- 1Password `cpace` (Cure53-audited CPace): https://github.com/1Password/cpace
- turmoil: https://github.com/tokio-rs/turmoil
- notify-rust platform notes: https://docs.rs/notify-rust/
