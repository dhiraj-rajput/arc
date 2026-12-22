# Arc Threat Model (STRIDE Analysis)

- **Version:** 1.0 (Phase 10 Security Hardening)
- **Date:** 2026-12-22
- **Scope:** `arcd`, `arc-core`, `arc-proto`, `arc-safety`, `arc-identity`, `arc-storage`, `arc-ipc`, `arc-transport-iroh`, `arc-notify`, `arc-ffi`, `packages/arc-share`, `apps/arc_gui`, and self-hosted `iroh-relay` deployments.

---

## 1. System Overview & Trust Boundaries

Arc transfers files peer-to-peer with **zero central file storage**. Every deployment crosses four primary trust boundaries:

1. **TB1 — Network / WAN & Relay Boundary (Untrusted):** Remote QUIC peers, mDNS LAN announcements, STUN/NAT routers, and third-party or self-hosted `iroh-relay` servers.
2. **TB2 — Local Host / Multi-User IPC Boundary (Semi-Trusted):** Local Unix domain socket (`$XDG_RUNTIME_DIR/arc.sock` or `~/.arc/arc.sock`) or Windows named pipe (`\\.\pipe\arc-<user>`), plus local filesystem directories (`$ARC_DATA_DIR`, download target directories).
3. **TB3 — Untrusted Remote Payload & Metadata Boundary (Untrusted):** Remote share tickets (`arc1_<hex>`), folder manifests (`HashSeq` + file names), offer notes, peer display names, and downloaded bytes.
4. **TB4 — Mobile FFI Boundary (`crates/arc-ffi`, Trusted Caller / Defensive Boundary):** C-ABI surface (`arc_ffi_*`) exposed to Dart `dart:ffi` inside Android/iOS sandboxes.

---

## 2. Cryptographic & Protocol Foundations

| Layer | Primitive / Mechanism | Security Property |
| :--- | :--- | :--- |
| Transport | QUIC / TLS 1.3 (`iroh` 1.6, `rustls`) | Mutual endpoint authentication via Ed25519 `EndpointId`, AEAD confidentiality & integrity, forward secrecy via ephemeral ECDHE |
| Content Integrity | BLAKE3 verified streaming (`iroh-blobs` / Bao) | Incremental per-chunk verification against 256-bit root hash; corrupted or tampered chunks are rejected before reaching disk |
| Pairing | CPace PAKE (`pakery-cpace`) + 3-word SAS + Ed25519 signatures | Resistant to offline dictionary attacks and active MITM even over untrusted relays |
| Ticket Integrity | Binary framing + CRC32 (`arc1_<hex>`) + bounded clock skew | Detects copy/paste corruption; rejects expired tickets beyond `DEFAULT_CLOCK_SKEW_SECS` (3,600 s) |
| Key Storage | OS Keyring (macOS Keychain, Windows Credential Manager, Linux Secret Service) or `age` passphrase-encrypted keyfile (`0600`) | Long-term Ed25519 secrets never logged, never committed, and zeroized on drop (`zeroize`) |

---

## 3. STRIDE Threat Matrix & Implemented Mitigations

### S — Spoofing

| Threat | Mitigation in Code | Verification |
| :--- | :--- | :--- |
| Impersonating a paired contact or MITM on a relay | QUIC TLS 1.3 authenticates peer `EndpointId` (Ed25519 pubkey). Pairing binds `EndpointId` to a long-term Identity Key via signed `DeviceRecord` + CPace PAKE + mutual 3-word SAS confirmation (`crates/arc-identity`). | Unit/integration tests in `arc-identity`, `e2e-two-daemons.mjs`, live Linux ↔ Windows pairing E2E |
| Local other-user process connecting to `arcd` IPC | **Unix:** socket parent dir enforced `0700`, socket mode `0600`, and peer UID verified via `SO_PEERCRED` (`crates/arc-ipc/src/platform_ipc/unix.rs`). **Windows:** explicit owner-only SID DACL + `reject_remote_clients(true)` (`windows.rs`). | `arc-ipc` platform tests + Windows MSVC CI E2E |
| Key-mismatch / silent identity replacement during contact merge | `MergeOutcome` detects conflicting fingerprints / revoked devices and surfaces security alerts instead of silently overwriting trust (`crates/arc-identity`). | `arc-identity` unit tests + `arcd` wiring |

### T — Tampering

| Threat | Mitigation in Code | Verification |
| :--- | :--- | :--- |
| Relay or network attacker alters file bytes in transit | End-to-end QUIC TLS 1.3 encryption + BLAKE3 Bao verified streaming (`iroh-blobs`). Relays only forward opaque encrypted UDP/QUIC frames. | Docker Netlab `N05` (`--force-relay`), `N06` (dual symmetric NAT), `arc verify` |
| Malicious filename path traversal (`../../.bashrc`, absolute paths, Windows drive prefixes, NTFS reserved names `CON`/`NUL`, trailing dots/spaces) | `arc_safety::sanitize_rel_path` & `sanitize_component` normalize to NFC, reject `..`/rooted/prefix paths, escape illegal characters, neutralize Windows reserved device names, enforce `MAX_COMPONENT_BYTES` (255) & `MAX_PATH_BYTES` (4096), and use `AtomicReceiverFile` staging + no-overwrite collision suffixes. | `arc-safety` unit & proptest suites + `fuzz/fuzz_targets/sanitize_path.rs` |
| Symlink escape during sender scan or receiver write | Sender scan (`scan_sender_path`) skips symlinks by default (`follow_symlinks = false`) and detects source-file drift via `FileFingerprint` (`crates/arc-safety/src/drift.rs`). Receiver writes into a private `.arc-tmp` staging path and atomically renames. | `arc-safety` tests + `arcd` drift tests |
| Terminal / ANSI / Unicode bidi spoofing (`RLO` `U+202E` disguising `.exe` as `.pdf`) | `sanitize_display` and `sanitize_json_text` strip ANSI ESC/CSI/OSC/DCS/C0/C1 control sequences, visibly escape bidi controls as `[U+XXXX]`, and cap display width & raw bytes against zero-width DoS. | `arc-safety` unit tests + `fuzz/fuzz_targets/sanitize_path.rs` |
| Downloaded executable marked trusted by OS | `apply_quarantine` applies NTFS Alternate Data Stream `Zone.Identifier` (`ZoneId=3`) on Windows, `com.apple.quarantine` xattr on macOS, and `user.xdg.origin.url` on Linux (`crates/arc-safety/src/quarantine.rs`). | Cross-OS CI + live Windows NTFS `ZoneId=3` verification |

### R — Repudiation

| Threat | Mitigation in Code | Verification |
| :--- | :--- | :--- |
| Disputed transfer integrity or history | Every completed send/receive records peer/ticket, BLAKE3 `root_hash`, file count, byte count, destination path, and Unix timestamp in `redb` (`HISTORY_TABLE`), verifiable offline via `arc verify`. | `arc-storage` tests, `arc verify` E2E |

### I — Information Disclosure

| Threat | Mitigation in Code | Verification |
| :--- | :--- | :--- |
| IP address leak when user requests anonymity via relay | `--force-relay` (`NetworkMode::ForceRelay`) disables mDNS and direct UDP hole-punching (`E21`). | Docker Netlab `N05` (`nftables` proof: **0 direct UDP packets**) |
| Accidental sharing of `/` or home directory | Refusal policy prevents sharing root `/` or the user's home directory (`crates/arcd`). | `arcd` unit tests |
| Unauthorized peer downloading a leaked ticket | Sender can pass `--approve` (`ApprovalRegistry` in `crates/arc-transport-iroh/src/approval.rs`), holding every incoming `GetRequest` until explicitly allowed via `arc approvals allow` / GUI. | `crates/arcd/tests/advanced_sharing.rs` |
| Secret leakage in logs, panics, or CI artifacts | `secrecy` + `zeroize` protect private keys; `#![forbid(unsafe_code)]` across core crates; `unwrap_used = "deny"` / `expect_used = "deny"` / `panic = "deny"`; `gitleaks` + `Semgrep` enforced on every push. | `Arc CI` (`Secrets & SAST`, `Rust Lint & Supply Chain`) |
| Ticket bearer confidentiality | **Residual Risk:** Anyone possessing an un-approved `arc1_<hex>` ticket while the sender is online can fetch the blobs before expiry or `arc cancel`. Mitigations: short TTL, `--approve`, `arc cancel` immediate revocation, or direct paired-contact offers (`--to @handle`). | Documented in user guidance; `cancel` revocation verified in E2E |

### D — Denial of Service

| Threat | Mitigation in Code | Verification |
| :--- | :--- | :--- |
| Unbounded memory allocation via malicious frame length or NDJSON line | `arc_proto::read_frame` validates `0 < len <= MAX_FRAME_BYTES` **before** allocating. `arc_ipc::read_bounded_line` caps lines at `MAX_IPC_LINE_BYTES` (1 MiB) with a bounded `32 KiB` drain budget and 3-strike malformed JSON disconnect (`I04`, `I05`). | `arc-proto` / `arc-ipc` tests + `wire_frame_decode` & `ipc_line_parse` fuzzers |
| Offer spam / disk exhaustion from unknown peers | 6-step policy engine (`crates/arc-core/src/policy.rs`): silent drop for blocked/revoked peers, 3 offers/hour cap for unknown peers (`UnknownRateLimiter`), global pending cap (`20`), per-peer cap (`5`), max offer size (`1 TiB`), and free-disk check with 5% headroom (`H13`). | `offer_simulation.rs` + `adversarial_simulation.rs` |
| Bandwidth saturation on shared links | Live global (`transfer.max-upload-bps`, `transfer.max-download-bps`) and per-transfer (`--limit-rate`) async token-bucket rate limiters (`crates/arc-transport-iroh/src/throttle.rs`). | `throttle.rs` unit tests + `advanced_sharing.rs` |
| Catastrophic glob backtracking in `.arcignore` | Linear/bounded iterative glob matcher in `crates/arc-safety/src/ignore/matcher.rs` (no regex engine). | `fuzz/fuzz_targets/arcignore_parse.rs` |

### E — Elevation of Privilege

| Threat | Mitigation in Code | Verification |
| :--- | :--- | :--- |
| Memory corruption in Rust code or FFI boundary | Workspace lint `unsafe_code = "deny"`; `#![forbid(unsafe_code)]` in `arc-core`, `arc-proto`, `arc-storage`, `arc-identity`, `arc-notify`, `xtask`. Only 2 audited unsafe boundaries exist: Windows Named Pipe DACL (`arc-ipc/src/platform_ipc/windows.rs`) and mobile C-ABI wrapper (`crates/arc-ffi/src/lib.rs`, guarded by null checks + `catch_unwind` + UTF-8 validation + Semgrep audit). | `cargo clippy -- -D warnings`, `Semgrep`, `arc-ffi` tests |
| Malicious third-party crate or npm dependency | `cargo deny` (advisories, licenses, bans `openssl-sys`, crates.io-only source), `cargo audit`, `bun audit --audit-level=moderate`, pinned GitHub Actions commit SHAs, CycloneDX SBOM + GitHub Artifact Attestations (`actions/attest-build-provenance`), and npm OIDC `--provenance`. | `Arc CI` + `.github/workflows/release.yml` |

---

## 4. Residual Risks & Operational Guidance

1. **Compromised Local OS Account:** Any process running as the same OS user (or root/Administrator) can access the user's keyring, IPC socket/pipe, and downloaded files. Arc protects *cross-user* and *network* boundaries, not same-user malware.
2. **Metadata Visibility to Public Relays:** Even though payloads are E2E encrypted, an `iroh-relay` observes peer IP addresses, `EndpointId` public keys, connection timestamps, and packet sizes/timing. High-privacy deployments should self-host `infra/relay/bootstrap-vm.sh`.
3. **Development Keyfile Mode (`ARC_INSECURE_DEV_KEY=1`):** Strictly for headless CI/testing; production users should rely on OS keyrings or passphrase-protected `age` keyfiles (ADR `0007`).
4. **Key Compromise Recovery:** See [ADR 0009: Identity Key Rotation & Device Revocation](adr/0009-key-rotation-and-revocation.md) for revocation and rotation procedures.
