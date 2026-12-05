# ADR 0005: Phase 2 Gate G1 Data Plane Assessment (`arc-plane-blobs` vs `arc-plane-stripe`)

- **Status:** Provisional (Loopback Gate Passed for Large/Mixed; Physical Hardware + Small-File Gate Open)
- **Date:** 2026-12-03
- **Deciders:** Arc engineering (Phase 2 Gate G1 harness v1)
- **Related:** `docs/ARC-PLAN.md` §3.9, §9, §15 (D1, D2), `docs/adr/0001-data-plane-and-congestion.md`, `docs/benchmarks/2026-12-03/phase2-gate-g1.md`, `crates/arc-bench/src/main.rs`

## Context

`docs/ARC-PLAN.md` §3.9 defines **Gate G1** as the Phase 2 decision gate determining whether Arc's default `DataPlane` implementation (`iroh-blobs` 0.105 over `iroh` 1.6) satisfies throughput, small-file, and memory targets, or whether `arc-plane-stripe` must be implemented for failing workload classes before Phase 3:

1. **Wired LAN (1 GbE & 2.5 GbE):** `≥ 80%` of `iperf3` goodput, disk-to-disk on NVMe.
2. **Wi-Fi 6 (same router):** `≥ 70%` of `iperf3` on the same radio, same minute.
3. **Many small files (`100,000 × 4 KiB`):** within `2×` of `rsync` over SSH on the same link.
4. **Memory:** `≤ 128 MiB` RSS per active transfer.

To establish repeatable measurement tooling (`benchmark harness v1`), `crates/arc-bench/` was implemented and executed in WSL2 (`rustc 1.96.0`, release fat-LTO) across `large` (`256 MiB`), `small` (`5,000 × 4 KiB`), and `mixed` (`1 × 32 MiB + 10 × 1 MiB + 200 × 4 KiB`) disk-to-disk loopback workloads (`docs/benchmarks/2026-12-03/phase2-gate-g1.md`).

## Observed Loopback Evidence (`2026-12-03`)

- **`large` (`256 MiB`, `cubic`, `32/64 MiB` windows):** `162.9 MB/s` median transfer (`169.7 MB/s` peak), `109.9 MB/s` median E2E, `10.2%` hash/import share, `346.6 MiB` combined dual-endpoint `VmHWM`.
- **`large` (`256 MiB`, `bbr`, `32/64 MiB` windows):** `151.4 MB/s` median transfer (`158.0 MB/s` peak), `100.6 MB/s` median E2E, `9.7%` hash/import share, `347.7 MiB` combined dual-endpoint `VmHWM`.
- **`small` (`5,000 × 4 KiB`, `cubic`, `32/64 MiB` windows):** `5.3 MB/s` median transfer, `2.4 MB/s` median E2E, `49.9%` hash/import share (`3.892–8.298s` staging + `3.584–6.274s` transfer), `157.1 MiB` combined `VmHWM`.
- **`mixed` (`211` files, `42.78 MiB`, `cubic`, `32/64 MiB` windows):** `46.9 MB/s` median transfer, `33.1 MB/s` median E2E, `18.8%` hash/import share, `109.4 MiB` combined `VmHWM`.

## Assessment

1. **`iroh-blobs` passes the WSL2 loopback baseline for `large` and `mixed` transfers:**
   - With `32 MiB` `stream_receive_window` and `64 MiB` `send_window`, `CubicConfig` sustains `162.9 MB/s` median transfer (`169.7 MB/s` peak) disk-to-disk on a low-power laptop CPU (`i5-8250U`) running both endpoints in one process—exceeding 1 GbE wire speed.
   - `CubicConfig` remains the better default than `Bbr3Config` on loopback (`162.9` vs `151.4 MB/s` median transfer), while keeping congestion control configurable (Decision D2) for Wi-Fi 6 / WAN testing.
2. **Two explicit risk areas flagged by loopback data:**
   - **Small-file `Collection` overhead:** `5,000 × 4 KiB` files took `7.80–15.03s` E2E (`~1.56–3.01 ms/file`), split nearly 50/50 between `FsStore` import/redb commits and per-blob `hash_seq` retrieval. At `100,000 × 4 KiB`, unbatched `iroh-blobs` `Collection` transfers risk missing the `≤ 2× rsync over SSH` target unless either small-file batching/streaming (e.g., tar-like framing or `arc-plane-stripe`) is used.
   - **Memory (`VmHWM`) under large transfers:** Single-process combined `VmHWM` reached `346.6–347.7 MiB` for `256 MiB` (`sender + receiver` `FsStore` + `Endpoint`s). Single-role (`arcd` sender-only or receiver-only) RSS on `1 GiB` / `10 GiB` transfers must be measured separately to confirm `≤ 128 MiB` per active transfer.
3. **Why `arc-plane-stripe` CANNOT be locked out yet:**
   - WSL2 loopback lacks `iperf3` and exercises neither physical NICs/drivers/radios nor `100,000 × 4 KiB` vs `rsync`.
   - Per `docs/ARC-PLAN.md` §3.9, the physical hardware gate remains mandatory before locking out `arc-plane-stripe`:
     - Wired **1 GbE** and **2.5 GbE** NVMe disk-to-disk vs `iperf3` (`≥ 80%`).
     - **Wi-Fi 6** (same router, same minute) vs `iperf3` (`≥ 70%`).
     - `tc netem` WAN loss/latency profiles (`0.1–5%` loss, `5–300 ms` RTT).
     - `100,000 × 4 KiB` small-file tree vs `rsync` over SSH (`≤ 2×`).
     - Isolated single-process `VmHWM` RSS (`≤ 128 MiB`).

## Decision

1. **Keep `iroh-blobs` (`arc-plane-blobs`) as the active default `DataPlane` implementation** and retain `CubicConfig` + `32/64 MiB` tuned QUIC windows as the baseline configuration based on passing WSL2 loopback numbers.
2. **Do NOT lock out or delete the `DataPlane` abstraction for `arc-plane-stripe` yet.** Keep the `DataPlane` trait boundary intact until physical **1 GbE**, **2.5 GbE**, **Wi-Fi 6**, `tc netem` WAN, `100,000 × 4 KiB` vs `rsync`, and `iperf3` hardware measurements are recorded on two physical machines.
3. **Target small-file path for follow-up evaluation:** When hardware benchmarks run, compare `arc-bench --workload small --small-count 100000` directly against `rsync -a` over SSH; if `iroh-blobs` misses the `2×` threshold, implement `arc-plane-stripe` (or packed small-file streaming behind `DataPlane`) specifically for the many-small-files class without changing `arc-core` or wire framing outside `DataPlane`.
