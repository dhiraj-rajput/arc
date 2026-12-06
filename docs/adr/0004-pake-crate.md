# ADR 0004: PAKE Crate Selection (Decision D5)

- **Status:** Accepted (Phase 0 Spike 5)
- **Date:** 2026-12-03
- **Deciders:** Arc engineering (Phase 0 Spike 5)
- **Related:** `docs/ARC-PLAN.md` §4.2, §11 (Phase 0 Spike 5, Phase 4), §13.1, §15 (D5), `deny.toml`

## Context

Arc pairs two devices on first contact using a short one-time pairing code (balanced PAKE, where both sides hold the same temporary weak secret) followed by optional SAS verification (`docs/ARC-PLAN.md` §4.2).

`docs/ARC-PLAN.md` originally noted `1Password/cpace` as the Cure53-audited balanced PAKE candidate while flagging in Spike 5 / Appendix B that `1Password/cpace` had no GitHub releases and needed verification against crates.io.

Spike 5 checked all candidate crates via `cargo info`, the crates.io registry API, and upstream `Cargo.toml` / `README.md` metadata without modifying the root `Cargo.toml`.

## Findings

| Candidate                  | Crates.io Status               | Latest Version                         | Upstream Repo                            | License             | MSRV                | Audit / Notes                                                                                                                                                                                                                                                             |
| -------------------------- | ------------------------------ | -------------------------------------- | ---------------------------------------- | ------------------- | ------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `1Password/cpace`          | **Not published** on crates.io | `0.1.0` in repo (no git tags/releases) | `https://github.com/1password/cpace`     | `MIT OR Apache-2.0` | Edition 2018        | Cure53 audit (2022, `./assets/2022-Cure53-Audit.pdf`, no significant findings). `Cargo.toml` package name is `pake-cpace`, which collides on crates.io with `jedisct1/rust-cpace`. Enforces key confirmation over `draft-irtf-cfrg-cpace/06` with Ristretto255 + SHA-512. |
| `cpace` (crates.io)        | Published (`2020-05-01`)       | `0.1.0`                                | `https://github.com/hdevalence/cpace`    | `BSD-3-Clause`      | unknown             | **Not** `1Password/cpace`. Unmaintained since May 2020 (2,324 total downloads, 1 release). Unaudited.                                                                                                                                                                     |
| `pake-cpace` (crates.io)   | Published (`2023-12-15`)       | `0.1.7`                                | `https://github.com/jedisct1/rust-cpace` | `ISC`               | unknown             | **Not** `1Password/cpace` (it is the upstream Frank Denis crate that 1Password originally forked and rewrote). Unaudited.                                                                                                                                                 |
| `pakery-cpace` (crates.io) | Published (`2026-10-26`)       | `0.6.2`                                | `https://github.com/djx-y-z/pakery`      | `MIT OR Apache-2.0` | `1.88`              | Active (`10` releases, `11,136` downloads). Implements `draft-irtf-cfrg-cpace` with `#![forbid(unsafe_code)]`, `subtle`, `zeroize`, `no_std`. Author disclaimer: **not independently audited**.                                                                           |
| `opaque-ke` (crates.io)    | Published (`2026-11-13` pre)   | `4.0.1` stable (`5.0.0-pre.0`)         | `https://github.com/facebook/opaque-ke`  | `Apache-2.0 OR MIT` | `1.88` (on 5.0-pre) | RFC 9807 **augmented** PAKE (aPAKE), not a balanced PAKE. Widely adopted (`1,148,771` downloads), mature, `no_std`. Overkill/asymmetric for symmetric device-to-device pairing unless a server-assisted flow is added later.                                              |

### Supply-Chain Policy Interaction (`deny.toml`)

`deny.toml` enforces:

```toml
[sources]
unknown-registry = "deny"
unknown-git = "deny"
allow-registry = ["https://github.com/rust-lang/crates.io-index"]
allow-git = []
```
Because `allow-git = []`, `1Password/cpace` cannot be consumed as a `git = "https://github.com/1password/cpace"` dependency without either relaxing `deny.toml` or vendoring the audited source under a workspace-reviewed internal crate/patch. In addition, `1Password/cpace` pins `curve25519-dalek = "4.0.0"` and `getrandom = "0.2"`, whereas the workspace currently resolves `curve25519-dalek v5.1.0` (via `ed25519-dalek 3.0.0`), so pulling it directly would also duplicate `curve25519-dalek` majors.

## Decision

1. **Do NOT use `cpace 0.1.0` or `pake-cpace 0.1.7` from crates.io** — neither is `1Password/cpace`, and neither meets Arc's maintenance/audit bar.
2. **Primary candidate for Phase 4 balanced PAKE:**
   - Use **`pakery-cpace` (`0.6.x`)** from crates.io (paired with `pakery-crypto`) if we require a pure crates.io dependency under `deny.toml` (`allow-git = []`), **subject to** the Phase 10 independent cryptographic/pairing review and explicit key-confirmation + transcript-binding verification in `arc-identity`.
   - **Alternative (if Cure53-audited code is preferred over crates.io packaging):** vendor a pinned commit of **`1Password/cpace`** (`MIT OR Apache-2.0`) inside `crates/arc-identity` (or a small internal workspace crate) with explicit provenance/audit notes and update its `curve25519-dalek` dependency during Phase 4 evaluation—avoiding `allow-git` exceptions while preserving the Cure53-audited CPace-Ristretto255 + key-confirmation implementation. Re-evaluate before Phase 4 implementation whether `pakery-cpace` or vendored `1Password/cpace` wins; keep the pairing protocol behind an `arc-identity` trait boundary so swapping implementations requires no wire format change if both implement `draft-irtf-cfrg-cpace`.
3. **Keep `opaque-ke` (`4.0.1`) as the fallback** only if Arc later adds server-assisted/mailbox aPAKE flows (`ARC-PLAN.md` §4.2).
4. **Rule from §4.2 remains binding:** treat any PAKE integration as unaudited-by-us until the Phase 10 security review, enforce rate limiting (5 failed attempts burn the pairing code), and keep optional 4-word SAS comparison for high-risk contacts.
