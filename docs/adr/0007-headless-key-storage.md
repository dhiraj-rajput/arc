# ADR 0007: Headless & OS Key Storage Story (Decision D8)

- **Status:** Accepted (Phase 4)
- **Date:** 2026-12-04
- **Related:** `docs/ARC-PLAN.md` §4.6, §15 (D8), `G11`–`G13`

## Context

Arc stores long-term Ed25519 identity private keys and per-device Ed25519 private keys locally. Interactive desktops provide an OS keyring (macOS Keychain, Windows Credential Manager, Linux Secret Service), whereas servers, containers, and WSL2 headless shells often lack an unlocked Secret Service daemon.

## Decision

1. **OS Keyring First (`keyring 4.2`)**:
   - Probe `keyring::Entry::new("arc-share", account)` using native OS stores (`v1` feature: Apple Keychain, Windows Credential Manager, pure-Rust Linux `zbus-secret-service-keyring-store`).
2. **Headless `age 0.13` Encrypted Keyfile Fallback**:
   - When the OS keyring is unavailable or locked, store encrypted secret keys at `<data_dir>/identity.key.age` using `age = { version = "0.13", default-features = false }` passphrase encryption (`ARC_KEY_PASSPHRASE` or interactive prompt) and atomic temp-file + rename with `0600` Unix permissions (`G11`).
   - Refuse to read or load a keyfile whose Unix permissions are broader than `0600` (return a clear actionable fix command: `chmod 600 <path>`), and refuse corrupt ciphertext cleanly.
3. **Fail Fast When Locked & Headless (`G12`)**:
   - In non-interactive mode, if neither an unlocked OS keyring nor `ARC_KEY_PASSPHRASE` (nor explicit opt-in `ARC_INSECURE_DEV_KEY=1` for ephemeral/dev automation) is available, refuse to start with clear recovery instructions rather than generating unencrypted keys silently.
4. **Encrypted Backup & Restore (`G13`)**:
   - `export_identity_backup` / `import_identity_backup` serialize only the Ed25519 identity keypair inside passphrase-encrypted `age` armor/bytes, preserving all peer contact trust records in `ArcStore`.
