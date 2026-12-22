# ADR 0009: Identity Key Rotation & Device Revocation

- **Status:** Accepted (Phase 10 Security Hardening)
- **Date:** 2026-12-22
- **Related:** [docs/THREAT-MODEL.md](../THREAT-MODEL.md), [ADR 0004](0004-pake-crate.md), [ADR 0007](0007-headless-key-storage.md), `crates/arc-identity`

---

## Context

Arc separates each user's cryptographic presence into two distinct Ed25519 keypairs:

1. **Long-Term Identity Key (`IdKey`):** Identifies a person (`@handle-<shortTag>`), signs `DeviceRecord` authorizations, and anchors trust across all of a user's devices.
2. **Per-Device Transport Key (`DevKey` / `EndpointId`):** Unique per laptop/phone/server; authenticates QUIC/TLS 1.3 connections and is bound to `IdKey` via a signed `DeviceRecord`.

Users must be able to:
- Revoke a lost or stolen device without invalidating their other devices or forcing every contact to re-pair from scratch.
- Rotate a compromised or aging long-term `IdKey` with verifiable cryptographic continuity (when uncompromised) or explicit out-of-band SAS re-verification (when compromised).
- Maintain forward secrecy so compromising a long-term key later never decrypts past transfers.

---

## Decision

### 1. Forward Secrecy (Already Enforced Per Session)
- Every QUIC transfer negotiates fresh ephemeral ECDHE session keys under TLS 1.3 (`rustls` / `iroh` 1.6).
- Every pairing session uses fresh ephemeral CPace PAKE keys (`pakery-cpace`).
- Consequently, later disclosure of `IdKey` or `DevKey` cannot decrypt previously captured ciphertext.

### 2. Device Revocation (`arc contacts revoke` / Self-Device Revocation)
- **Local Peer Revocation (Implemented):** `contact.revoke` / `ContactTrust::Revoked` immediately marks the contact or device revoked in `arc-storage` (`CONTACTS_TABLE`).
  - Policy engine Step 1 (`evaluate_offer_policy`) silently drops all inbound offers from any revoked identity or device (`PolicyDecision::DropSilent`).
  - `contacts.presence` skips probing blocked/revoked peers.
  - `MergeOutcome` refuses to silently restore trust if an incoming signed record references a previously revoked key, emitting a security alert instead.
- **Self-Device Revocation (Signed Tombstone):**
  - When a user revokes one of their own lost devices (`DevKey_lost`), another authorized device holding `IdKey` issues a monotonic `DeviceRevocation { identity_pub, revoked_device_pub, revoked_at_unix, seq, sig_by_id }`.
  - Revocation tombstones are gossiped opportunistically during peer handshake / `IdentityAnnounce` exchanges. Receiving peers verify `sig_by_id` against the pinned `IdKey`, mark `DevKey_lost` permanently revoked in `CONTACTS_TABLE`, and reject future QUIC connections or offers from `DevKey_lost`.

### 3. Planned Long-Term Identity Key Rotation (Dual-Signed Transition)
When rotating `IdKey_old` → `IdKey_new` proactively (e.g., annual rotation or hardware upgrade):
1. Generate fresh Ed25519 `IdKey_new` in OS keyring / `age` store and re-sign active `DeviceRecord`s under `IdKey_new`.
2. Construct a **dual-signed** `IdentityRotationProof`:
   - Payload: `domain = "arc-id-rotate-v1" || old_id_pub || new_id_pub || rotated_at_unix || seq`
   - `sig_old = Ed25519::sign(IdKey_old, payload)` (proves continuity from the old identity)
   - `sig_new = Ed25519::sign(IdKey_new, payload)` (proves possession of the new private key, preventing rogue-key substitution)
3. Peers receiving `IdentityRotationProof` verify **both** signatures, confirm `seq` strictly increases and `old_id_pub` is not already revoked, atomically update the pinned `identity_pub` to `new_id_pub`, retain the contact's trust policy, and record an audit notice in transfer/contact history.
4. `IdKey_old` is marked superseded and rejected for any future non-rotation signatures after a 24-hour grace window.

### 4. Emergency Compromise Recovery (Out-of-Band Re-Pairing)
If `IdKey_old` itself is suspected compromised (an attacker holds the private key):
- Dual-signed rotation MUST NOT be relied on alone because an attacker could race a competing rotation proof.
- Instead, the user revokes the compromised contact record out-of-band, generates a brand-new `IdKey_new`, and re-pairs with contacts via CPace PAKE + verbal/in-person 3-word SAS confirmation.
- If a peer ever observes **two conflicting `IdentityRotationProof`s** (equivocation for the same `old_id_pub` and `seq`), the peer MUST immediately freeze the contact into `Revoked / Alert` state and require manual SAS re-pairing.

---

## Consequences

- **Zero Central PKI:** Device revocation and key rotation work completely peer-to-peer without a central revocation server or CA.
- **Equivocation Safety:** Dual-signed proofs + conflict-freeze ensure an attacker with a stolen `IdKey_old` cannot silently hijack a contact once the legitimate user also rotates.
- **Auditability:** All trust transitions (`Pending`, `Verified`, `Blocked`, `Revoked`, `Rotated`) are logged durably in `redb` and surfaced in CLI/TUI/Flutter GUI.
