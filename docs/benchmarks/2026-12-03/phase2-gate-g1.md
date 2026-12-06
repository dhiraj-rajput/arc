# Phase 2 Gate G1 — `arc-bench` v1 WSL2 Loopback Benchmark Report

- **Date:** 2026-12-03
- **Binary:** `crates/arc-bench/src/main.rs` (`arc-bench 0.1.0`, release LTO build at `/home/allus/.cache/arc-target/release/arc-bench`)
- **Status:** **WSL2 Loopback Complete** — 4 configurations × 3 runs executed disk-to-disk on loopback; **physical hardware LAN / Wi-Fi 6 / `tc netem` / `iperf3` / `rsync` gate remains open** before locking out `arc-plane-stripe` (`docs/adr/0005-gate-g1-data-plane.md`).

## Environment Metadata (Observed in WSL2)

| Property                  | Observed Value                                                                                                      |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| Host / Kernel             | `Linux DESKTOP-2E0KDCU 6.6.87.2-microsoft-standard-WSL2 #1 SMP PREEMPT_DYNAMIC Thu Jun  5 18:30:46 UTC 2025 x86_64` |
| CPU                       | `Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz` (4 cores, 2 threads/core, 8 CPUs)                                        |
| Memory                    | `3.8Gi` RAM, `1.0Gi` Swap                                                                                           |
| Temp disk (`/tmp` on `/`) | `/dev/sdd` (`1007G` total, `931G` avail)                                                                            |
| Rust toolchain            | `rustc 1.96.0 (ac68faa20 2026-05-25)`, `cargo 1.96.0 (30a34c682 2026-05-25)`                                        |
| `iroh` / `noq-proto`      | `1.6.0` / `1.6.0`                                                                                                   |
| `iroh-blobs`              | `0.105.0` (`redb v4.6.0`)                                                                                           |
| `blake3`                  | `1.8.9` (`rayon`, `mmap` features enabled)                                                                          |
| `iperf3`                  | **NOT INSTALLED** (`command -v iperf3` exited non-zero)                                                             |
| `rsync`                   | `/usr/bin/rsync` (not exercised in loopback run)                                                                    |

## Verification Checks Executed

1. `cargo fmt --check`: **PASS**
2. `cargo clippy -p arc-bench --all-targets -- -D warnings`: **PASS**
3. `cargo nextest run -p arc-bench`: **PASS** (`3 tests run: 3 passed, 0 skipped` — `workload_specs_match_expected_counts_and_bytes`, `summary_stats_compute_median_p95_min_max`, `small_collection_round_trip_smoke_50_files`)
4. `cargo build --release -p arc-bench` (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`): **PASS** (`7m 09s`)

## Summary Table (Loopback, Sender + Receiver `FsStore` & `Endpoint` in One Process)

> Note: `peak_VmHWM` is process-wide high-water mark from `/proc/self/status`, which includes **both** sender and receiver `FsStore` (`redb`) + QUIC `Endpoint` instances inside the single `arc-bench` process, as well as any monotonic high-water growth across runs within that process.

| Workload | Files                        | Payload                | `--cc`  | Windows (`rwnd`/`swnd`) | Runs | Transfer MB/s (med / p95 / min / max) | Transfer MiB/s (med) | E2E MB/s (med / p95 / min / max) | E2E MiB/s (med) | Hash Share % (med) | Peak `VmHWM` (MiB) |
| -------- | ---------------------------- | ---------------------- | ------- | ----------------------- | ---- | ------------------------------------- | -------------------- | -------------------------------- | --------------- | ------------------ | ------------------ |
| `large`  | 1                            | 256.00 MiB (268.44 MB) | `cubic` | 32 / 64 MiB             | 3    | **162.9** / 169.0 / 92.5 / 169.7      | 155.4                | **109.9** / 112.6 / 69.4 / 112.9 | 104.8           | 10.2%              | 346.6              |
| `large`  | 1                            | 256.00 MiB (268.44 MB) | `bbr`   | 32 / 64 MiB             | 3    | **151.4** / 157.4 / 137.2 / 158.0     | 144.4                | **100.6** / 108.0 / 86.1 / 108.9 | 96.0            | 9.7%               | 347.7              |
| `small`  | 5,000 × 4 KiB                | 19.53 MiB (20.48 MB)   | `cubic` | 32 / 64 MiB             | 3    | **5.3** / 5.7 / 3.3 / 5.7             | 5.1                  | **2.4** / 2.6 / 1.4 / 2.6        | 2.3             | 49.9%              | 157.1              |
| `mixed`  | 211 (1×32M + 10×1M + 200×4K) | 42.78 MiB (44.86 MB)   | `cubic` | 32 / 64 MiB             | 3    | **46.9** / 51.5 / 38.3 / 52.0         | 44.8                 | **33.1** / 39.9 / 32.5 / 40.7    | 31.6            | 18.8%              | 109.4              |

## Raw Observed Output

```text
=== RUN 1: large cubic ===
arc-bench: workload=large, files=1, payload=256.00 MiB (268.44 MB, 268435456 bytes), cc=cubic, tuned_windows=true, runs=3
run 1/3: import=0.275s transfer=2.901s (92.5 MB/s | 88.2 MiB/s) export=0.689s total=3.866s (e2e 69.4 MB/s | 66.2 MiB/s) hash_share=7.1% VmHWM=308.4 MiB
run 2/3: import=0.247s transfer=1.582s (169.7 MB/s | 161.8 MiB/s) export=0.548s total=2.377s (e2e 112.9 MB/s | 107.7 MiB/s) hash_share=10.4% VmHWM=338.5 MiB
run 3/3: import=0.249s transfer=1.647s (162.9 MB/s | 155.4 MiB/s) export=0.547s total=2.444s (e2e 109.9 MB/s | 104.8 MiB/s) hash_share=10.2% VmHWM=346.6 MiB
summary (workload=large, cc=cubic, tuned_windows=true, runs=3):
  transfer_MB/s : median=162.9 p95=169.0 min=92.5 max=169.7 (MiB/s: median=155.4 p95=161.2 min=88.2 max=161.8)
  e2e_MB/s      : median=109.9 p95=112.6 min=69.4 max=112.9 (MiB/s: median=104.8 p95=107.4 min=66.2 max=107.7)
  hash_share_%  : median=10.2% p95=10.4% min=7.1% max=10.4%
  peak_VmHWM    : 346.6 MiB
=== RUN 2: large bbr ===
arc-bench: workload=large, files=1, payload=256.00 MiB (268.44 MB, 268435456 bytes), cc=bbr, tuned_windows=true, runs=3
run 1/3: import=0.259s transfer=1.773s (151.4 MB/s | 144.4 MiB/s) export=0.636s total=2.668s (e2e 100.6 MB/s | 96.0 MiB/s) hash_share=9.7% VmHWM=320.2 MiB
run 2/3: import=0.257s transfer=1.956s (137.2 MB/s | 130.9 MiB/s) export=0.905s total=3.118s (e2e 86.1 MB/s | 82.1 MiB/s) hash_share=8.2% VmHWM=337.0 MiB
run 3/3: import=0.264s transfer=1.699s (158.0 MB/s | 150.7 MiB/s) export=0.503s total=2.466s (e2e 108.9 MB/s | 103.8 MiB/s) hash_share=10.7% VmHWM=347.7 MiB
summary (workload=large, cc=bbr, tuned_windows=true, runs=3):
  transfer_MB/s : median=151.4 p95=157.4 min=137.2 max=158.0 (MiB/s: median=144.4 p95=150.1 min=130.9 max=150.7)
  e2e_MB/s      : median=100.6 p95=108.0 min=86.1 max=108.9 (MiB/s: median=96.0 p95=103.0 min=82.1 max=103.8)
  hash_share_%  : median=9.7% p95=10.6% min=8.2% max=10.7%
  peak_VmHWM    : 347.7 MiB
=== RUN 3: small cubic ===
arc-bench: workload=small, files=5000, payload=19.53 MiB (20.48 MB, 20480000 bytes), cc=cubic, tuned_windows=true, runs=3
run 1/3: import=8.298s transfer=6.274s (3.3 MB/s | 3.1 MiB/s) export=0.462s total=15.033s (e2e 1.4 MB/s | 1.3 MiB/s) hash_share=55.2% VmHWM=112.5 MiB
run 2/3: import=4.241s transfer=3.845s (5.3 MB/s | 5.1 MiB/s) export=0.493s total=8.579s (e2e 2.4 MB/s | 2.3 MiB/s) hash_share=49.4% VmHWM=144.5 MiB
run 3/3: import=3.892s transfer=3.584s (5.7 MB/s | 5.4 MiB/s) export=0.325s total=7.801s (e2e 2.6 MB/s | 2.5 MiB/s) hash_share=49.9% VmHWM=157.1 MiB
summary (workload=small, cc=cubic, tuned_windows=true, runs=3):
  transfer_MB/s : median=5.3 p95=5.7 min=3.3 max=5.7 (MiB/s: median=5.1 p95=5.4 min=3.1 max=5.4)
  e2e_MB/s      : median=2.4 p95=2.6 min=1.4 max=2.6 (MiB/s: median=2.3 p95=2.5 min=1.3 max=2.5)
  hash_share_%  : median=49.9% p95=54.7% min=49.4% max=55.2%
  peak_VmHWM    : 157.1 MiB
=== RUN 4: mixed cubic ===
arc-bench: workload=mixed, files=211, payload=42.78 MiB (44.86 MB, 44859392 bytes), cc=cubic, tuned_windows=true, runs=3
run 1/3: import=0.207s transfer=0.862s (52.0 MB/s | 49.6 MiB/s) export=0.034s total=1.103s (e2e 40.7 MB/s | 38.8 MiB/s) hash_share=18.8% VmHWM=86.0 MiB
run 2/3: import=0.177s transfer=1.170s (38.3 MB/s | 36.6 MiB/s) export=0.033s total=1.380s (e2e 32.5 MB/s | 31.0 MiB/s) hash_share=12.8% VmHWM=102.6 MiB
run 3/3: import=0.366s transfer=0.956s (46.9 MB/s | 44.8 MiB/s) export=0.033s total=1.355s (e2e 33.1 MB/s | 31.6 MiB/s) hash_share=27.0% VmHWM=109.4 MiB
summary (workload=mixed, cc=cubic, tuned_windows=true, runs=3):
  transfer_MB/s : median=46.9 p95=51.5 min=38.3 max=52.0 (MiB/s: median=44.8 p95=49.1 min=36.6 max=49.6)
  e2e_MB/s      : median=33.1 p95=39.9 min=32.5 max=40.7 (MiB/s: median=31.6 p95=38.1 min=31.0 max=38.8)
  hash_share_%  : median=18.8% p95=26.2% min=12.8% max=27.0%
  peak_VmHWM    : 109.4 MiB
```

## Observations & Open Hardware Gate

1. **Large single-file loopback (`256 MiB`):**
   - `CubicConfig` with `32 MiB stream_receive_window` + `64 MiB send_window` achieved **162.9 MB/s** median transfer (**169.7 MB/s** peak; **109.9 MB/s** median E2E), outperforming `Bbr3Config` (**151.4 MB/s** median transfer, **100.6 MB/s** median E2E) on WSL2 loopback. Both exceed 1 GbE line rate (~125 MB/s) in wire transfer goodput.
2. **Many small files (`5,000 × 4 KiB` in `Collection`):**
   - Even with 32-way bounded import/export concurrency, `import` consumed **3.892–8.298s** (**49.9% median** hash/import share) and `HashAndFormat::hash_seq` transfer took **3.584–6.274s** (**5.3 MB/s** median transfer, **2.4 MB/s** median E2E), due to per-blob `redb` transactions and per-blob protocol round-trips inside `iroh-blobs`.
3. **Peak RSS (`VmHWM`):**
   - Combined single-process `peak_VmHWM` (running both sender and receiver `FsStore` + `Endpoint` in one process) reached **346.6 MiB** (`cubic`) / **347.7 MiB** (`bbr`) on `256 MiB` large transfers, **157.1 MiB** on `5,000 × 4 KiB`, and **109.4 MiB** on `mixed`. Separate-process sender/receiver RSS must be measured on hardware to validate the `≤ 128 MiB RSS per active transfer` Gate G1 budget.
4. **Remaining Hardware Gate:**
   - Physical **1 GbE**, **2.5 GbE**, **Wi-Fi 6** (same router), and **`tc netem` WAN** runs (10+ runs per cell, cold & warm page cache, `1 GiB` / `10 GiB` / `100,000 × 4 KiB`) against `iperf3` and `rsync` over SSH are still required before making the final Gate G1 decision to lock out `arc-plane-stripe`.
