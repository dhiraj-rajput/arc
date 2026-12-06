# Phase 0 Spike 1 — `iroh` 1.6.0 + `iroh-blobs` 0.105.0 Loopback Benchmark

> Note: the throwaway code under `spikes/` was removed after these results were recorded; it remains in git history.

- **Date:** 2026-12-03
- **Binary:** `spikes/iroh-bench/src/main.rs` (`iroh-bench 0.1.0`, release LTO build)
- **Status:** **COMPLETE** — all 5 benchmark configurations executed (3 runs each, 256 MiB random payload, loopback disk-to-disk).

## Environment Metadata (Observed in WSL2)

| Property                   | Observed Value                                                                                                     |
| -------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| Host / Kernel              | `Linux DESKTOP-2E0KDCU 6.6.87.2-microsoft-standard-WSL2 #1 SMP PREEMPT_DYNAMIC Thu Jun 5 18:30:46 UTC 2025 x86_64` |
| CPU                        | `Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz` (4 cores, 8 threads)                                                    |
| Memory                     | `3.8 GiB` RAM, `1.0 GiB` Swap                                                                                      |
| Temp disk (`/tmp`)         | `/dev/sdd` (`ext4`, `1007G` total, `946G` avail)                                                                   |
| Rust toolchain             | `rustc 1.96.0 (ac68faa20 2026-05-25)`, `cargo 1.96.0 (30a34c682 2026-05-25)`                                       |
| `iroh`                     | `1.6.0`                                                                                                            |
| `iroh-blobs`               | `0.105.0` (depends on `redb v4.6.0`)                                                                               |
| `iroh-mdns-address-lookup` | `0.6.1`                                                                                                            |
| `noq` / `noq-proto`        | `1.6.0` / `1.6.0`                                                                                                  |
| `blake3`                   | `1.8.9` (`rayon`, `mmap` features enabled)                                                                         |
| `iperf3`                   | **NOT INSTALLED** (`which iperf3` exited non-zero)                                                                 |

## Verification Checks Executed

1. `cargo fmt --check`: **PASS**
2. `cargo clippy -p iroh-bench --all-targets -- -D warnings`: **PASS**
3. `cargo test -p iroh-bench`: **PASS** (`1 passed; 0 failed` — `tests::mdns_builder_binds_when_configured`)
4. `cargo build --release -p iroh-bench` (fat LTO, `codegen-units = 1`, `opt-level = 3`): **PASS**
5. Release benchmark runs (`~/.cache/arc-target/release/iroh-bench`): **PASS**

## Measured Results (Loopback, Two Endpoints + Two `FsStore`s in One Process)

> Note: `max_VmHWM` includes **both** the sender and receiver `FsStore` (`redb`) + `Endpoint` instances inside the single benchmark process.

| Config (`--cc`, windows)                   | Size (MiB) | Runs | Median Transfer (MiB/s) | Median Transfer (MB/s) | Peak Transfer (MiB/s) | Median E2E (MiB/s) | Median Hash Share (%) | Max `VmHWM` (MiB) |
| ------------------------------------------ | ---------- | ---- | ----------------------- | ---------------------- | --------------------- | ------------------ | --------------------- | ----------------- |
| `default` (`CubicConfig`, default rwnd)    | 256        | 3    | 49.8                    | 52.2                   | 85.3                  | 37.3               | 5.5%                  | 303.9             |
| `cubic` (`CubicConfig`, default rwnd)      | 256        | 3    | 53.6                    | 56.2                   | 61.9                  | 37.2               | 13.1%                 | 301.2             |
| `bbr` (`Bbr3Config`, default rwnd)         | 256        | 3    | 47.5                    | 49.8                   | 81.9                  | 35.4               | 9.2%                  | 299.7             |
| `bbr` (`Bbr3Config`, 32/64 MiB windows)    | 256        | 3    | 72.7                    | 76.3                   | 90.0                  | 53.8               | 5.7%                  | 357.4             |
| `cubic` (`CubicConfig`, 32/64 MiB windows) | 256        | 3    | **139.9**               | **146.7**              | **164.7**             | **87.5**           | 10.8%                 | 351.4             |

## Key Takeaways

- Raising `stream_receive_window` to `32 MiB` and `send_window` to `64 MiB` produced a **2.6×** speedup for `CubicConfig` (`53.6 → 139.9 MiB/s`) and **1.5×** speedup for `Bbr3Config` (`47.5 → 72.7 MiB/s`) on WSL2 loopback.
- Shutdown ordering note: `Router::shutdown()` invokes `BlobsProtocol::shutdown()`, which already closes the sender `FsStore`; calling `sender_store.shutdown()` again returns `Sender closed`.
- Hardware LAN (1 GbE / 2.5 GbE / Wi-Fi 6) + `iperf3` baseline remains to be measured on two physical machines in Phase 2 Gate G1.
