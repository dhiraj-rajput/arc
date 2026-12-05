# Ponytail Minimalism & Arc Security Rules

Before creating any crate, file, module, trait, or abstraction, pass every item through the 5-step ladder:
1. **Does it need to exist in this phase?** If not, defer it.
2. **Is it already in the workspace?** Reuse it.
3. **Does Rust `std`, Node `22+` stdlib, or the OS already do it?** Use stdlib.
4. **Does a pinned dependency (`iroh`, `blake3`, `tokio`, `postcard`) already do it?** Use it.
5. **Otherwise:** Write the smallest, clearest, single-purpose implementation.

## Architecture & Security Invariants
- **`arc-core` purity:** Never import `iroh`, `iroh-blobs`, OS notification crates, or UI code in `arc-core`. Keep `#![forbid(unsafe_code)]` in `arc-core` and `arc-proto`.
- **No panics in production Rust:** `unwrap_used`, `expect_used`, and `panic` are denied outside `#[cfg(test)]`. Propagate typed errors cleanly.
- **Bounds before allocation:** Validate wire frame lengths, IPC line lengths, and string lengths *before* allocating buffers.
- **Untrusted inputs & escaping:** Sanitize all remote filenames, notes, and display names against path traversal (`..`, drive/UNC, symlinks, Windows reserved names) and terminal/bidi escape injection (`ESC`, C0/C1, `U+202A–U+202E`, `U+2066–U+2069`) before disk write, terminal print, or JSON output.
- **Local IPC security:** Never bind TCP. Use `0600` Unix sockets with UID `peer_cred` verification on Unix, and `first_pipe_instance` + current-user SID DACL named pipes on Windows.
- **Zero `postinstall`:** npm packages must work with `npm install --ignore-scripts`.

## Testing & Static Checks Gate
- Use clean descriptive test filenames (e.g., `framing.rs`, `cli.test.ts`) and document the corresponding `docs/ARC-PLAN.md` §10.3 catalog IDs in test comments/names.
- All changes must pass `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo deny check`, `cargo nextest run`, `biome check`, `tsc --noEmit`, `knip`, and `vitest`.
