# ADR 0002: npm Packaging, Naming, and Minimum Node Policy

- **Status:** Accepted
- **Date:** 2026-12-03
- **Related Decisions:** `docs/ARC-PLAN.md` §7.1, §13.4, §15 (D6, D10)

## Context

Arc delivers a Rust transfer daemon (`arcd`) alongside a TypeScript CLI and Ink 7 TUI (`arc-share`). We want zero-setup installation via `npm i -g arc-share` and `npx arc-share` across macOS, Linux (glibc and musl), and Windows, without running arbitrary install-time download scripts (`postinstall`) and without colliding with existing npm packages.

## Registry & Name Availability Check

Checked against `https://registry.npmjs.org` using `npm view` (npm `12.2.0`, 2026-12-03):

| Name                            | Registry Result                             | Status                                                                    |
| ------------------------------- | ------------------------------------------- | ------------------------------------------------------------------------- |
| `arc-share`                     | `404 Not Found`                             | Available                                                                 |
| `@arc-share/arcd-linux-x64-gnu` | `404 Not Found`                             | Available (requires claiming `@arc-share` npm org prior to first publish) |
| `arc`                           | `arc@1.0.0` (BSD, "draw great circle arcs") | Taken                                                                     |

## Decisions

### 1. Package Naming & Bin Aliases (D6)

- Publish the root package as **`arc-share`**.
- Expose two `bin` entries pointing to `./dist/cli.js`:
  - `arc` (primary UX command)
  - `arcsend` (fallback alias if `arc` collides with another tool on `PATH`, e.g., ArcGIS or `arc` CLI tools)

### 2. Platform-Specific `optionalDependencies` Without `postinstall`

Following the `napi-rs` distribution model, `arc-share` declares zero runtime npm dependencies for its launcher/IPC core and pins 8 exact-version `optionalDependencies`:

- `@arc-share/arcd-darwin-arm64` (`os: ["darwin"]`, `cpu: ["arm64"]`)
- `@arc-share/arcd-darwin-x64` (`os: ["darwin"]`, `cpu: ["x64"]`)
- `@arc-share/arcd-linux-x64-gnu` (`os: ["linux"]`, `cpu: ["x64"]`, `libc: ["glibc"]`)
- `@arc-share/arcd-linux-x64-musl` (`os: ["linux"]`, `cpu: ["x64"]`, `libc: ["musl"]`)
- `@arc-share/arcd-linux-arm64-gnu` (`os: ["linux"]`, `cpu: ["arm64"]`, `libc: ["glibc"]`)
- `@arc-share/arcd-linux-arm64-musl` (`os: ["linux"]`, `cpu: ["arm64"]`, `libc: ["musl"]`)
- `@arc-share/arcd-win32-x64-msvc` (`os: ["win32"]`, `cpu: ["x64"]`)
- `@arc-share/arcd-win32-arm64-msvc` (`os: ["win32"]`, `cpu: ["arm64"]`)

Manifests are generated deterministically by `scripts/gen-platform-pkgs.ts` with `files: ["bin"]` and **zero `postinstall`, `preinstall`, or `install` scripts**, ensuring full compatibility with `npm install --ignore-scripts` and air-gapped mirrors.

At runtime, `resolveDaemonBinary()` checks:

1. `ARC_DAEMON_BIN` environment override (for local development, Nix/Homebrew, or custom builds).
2. `(platform, arch, libc)` resolution, using `process.report?.getReport()` (`header.glibcVersionRuntime` / `sharedObjects`) with a `/lib/ld-musl-*` directory scan fallback on Linux.
3. `createRequire(import.meta.url).resolve("<pkg>/package.json")` and verifies the binary exists, failing with an actionable error explaining `--omit=optional` if absent.

### 3. Minimum Node.js Version Policy (D10)

- Set `"engines": { "node": ">=22.0.0" }` across `arc-share` and all platform packages.
- Enforce `assertNodeVersion(process.versions.node)` at CLI startup (`src/node-check.ts`) so Node 20 or older exits immediately with a clear upgrade message rather than failing on ESM/Ink 7 runtime incompatibilities.
- Rationale: Ink `7.1.1` requires `node >= 22`, and Node 22 LTS provides native `node:util` `parseArgs`, `Intl.Segmenter`, and ESM support with zero polyfills.

### 4. Supply Chain & Release Provenance

- Publish from GitHub Actions using npm **trusted publishing (OIDC)** and `--provenance` (requires `npm >= 11.5.1` on the release runner), with 2FA enabled on the `@arc-share` npm org.
- Build all 8 platform binaries and `arc-share` from the same commit SHA, attach SHA-256 checksums, signatures, and SBOMs, and verify `npm audit signatures` in CI.

## Consequences

- Zero install-time network fetches or arbitrary code execution.
- Installing with `--omit=optional` intentionally omits the binary and produces a clear recovery error (`ARC_DAEMON_BIN` or reinstalling without `--omit=optional`).
- Users on Node < 22 must upgrade Node or wait for future single-binary distribution channels (Homebrew, winget, scoop, cargo).
