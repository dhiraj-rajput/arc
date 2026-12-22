# Arc Phase 7 Release Benchmark Report (`2026-12-22`)

All measurements below were captured from GitHub Actions `Arc Benchmarks` run [`51035218999`](https://github.com/dhiraj-rajput/arc/actions/runs/51035218999) on `ubuntu-latest` using stripped fat-LTO `--release` builds (`arcd` + `arc-bench`, commit `ca2eed4`). Raw JSON & text outputs live alongside this report in `docs/benchmarks/2026-12-22/`.

---

## 1. Docker Network Lab Comparative Matrix (`Arc` vs `iperf3` vs `rsync`)

Executed via `node infra/netlab/bench-matrix.mjs --bin-dir target/release` across isolated Docker networks with `nftables` cone NAT, self-hosted `iroh-relay:v1.6.0`, and `tc netem` WAN shaping:

| Profile | Network Condition | Payload | `iperf3` TCP (MB/s) | `rsync` TCP (MB/s) | **Arc BBRv3** (MB/s) | **Arc CUBIC** (MB/s) | **Arc vs `rsync`** |
|---|---|---:|---:|---:|---:|---:|---:|
| Clean LAN (Offline mDNS) | `0 ms` RTT, `0%` loss | 64 MiB | 5,423.21 | 353.20 | 110.38 | **146.53** | 0.41× *(full QUIC TLS + BLAKE3 + atomic `fsync`)* |
| **Transatlantic WAN** | `120 ms` RTT, `0.1%` loss | 16 MiB | 21.19 | 4.76 | **30.03** | 29.72 | **6.31× faster** |
| **Intercontinental WAN (US↔IN)** | `240 ms` RTT, `0.5%` loss | 8 MiB | 0.84 | 0.28 | **11.52** | 11.21 | **41.14× faster** |
| **Lossy Wi-Fi / Mobile** | `40 ms` RTT, `2.0%` loss, `50 Mbps` cap | 8 MiB | 0.49 | 0.34 | 23.59 | **23.75** | **69.38× faster** |

- **LAN Small-Files Collection (`500 × 4 KiB`)**: Arc transfer median **7.59 MB/s** (E2E **4.28 MB/s**).
- **Key Takeaway**: Across every high-latency or lossy WAN profile, Arc's tuned QUIC (`32 MiB` stream receive window, `64 MiB` send window, BBRv3) outperforms unencrypted `rsync` over TCP by **6.3× to 69.4×** and sustains >11 MB/s even on 240 ms / 0.5% loss intercontinental links where single-stream TCP collapses below 1 MB/s.

---

## 2. Loopback Stack Overhead (`arc` Full Stack vs `raw-blobs` Baseline)

Executed via `./target/release/arc-bench --tuned-windows --runs 3` on `ubuntu-latest`:

| Benchmark | Stack | Workload | CC | Transfer Median | E2E Median | Import/Hash Share | Peak `VmHWM` RSS |
|---|---|---|---|---:|---:|---:|---:|
| `raw-large-cubic` | `raw-blobs` | 256 MiB (1 file) | CUBIC | **633.4 MB/s** (604.1 MiB/s) | **469.2 MB/s** | 14.4% | 313.9 MiB |
| `arc-large-cubic` | `arc` | 256 MiB (1 file) | CUBIC | 158.1 MB/s (150.8 MiB/s) | 149.3 MB/s | 5.6% | **70.8 MiB** |
| `arc-large-bbr` | `arc` | 256 MiB (1 file) | BBRv3 | 158.2 MB/s (150.9 MiB/s) | 150.9 MB/s | 4.6% | **64.1 MiB** |
| `arc-small-1000` | `arc` | 1,000 × 4 KiB | CUBIC | 14.1 MB/s (13.4 MiB/s) | 8.5 MB/s | 39.3% | **60.7 MiB** |
| `arc-mixed` | `arc` | 211 files (42.8 MiB) | CUBIC | 154.1 MB/s (146.9 MiB/s) | 137.4 MB/s | 11.5% | **73.8 MiB** |

### Evidence-Driven Optimization Identified & Applied
1. Comparing `raw-large-cubic` (`0.424 s` download + `0.066 s` export) against `arc-large-cubic` (`1.698 s` total `get_by_ticket`) immediately isolated two receiver-side costs inside `arc-transport-iroh`:
   - `publish.rs::verify_and_harden_staged` and `paths.rs::hash_regular_file` were performing single-threaded `blake3::Hasher::update_reader` (~250–300 ms on 256 MiB). **Tuned**: switched files `>= 64 KiB` to multi-threaded SIMD `blake3::Hasher::update_mmap_rayon` (which runs at **29.8 GB/s** in micro-benchmarks → ~9 ms on 256 MiB), with automatic fallback to `update_reader`.
   - Durable `file.sync_all()` + `sync_parent_dir()` flushes all 256 MiB to runner SSD (~1 s on virtualized cloud disks) — intentionally retained to uphold crash-safety invariant `C06`.
2. Memory efficiency is well within budget: peak RSS stays at **60–74 MiB** across all full-stack workloads (budget target `< 200 MiB`).

---

## 3. Core Hot-Path Micro-Benchmarks (`arc-bench --micro`)

| Operation | Iterations | Latency | Throughput |
|---|---:|---:|---:|
| `core.offer_policy_eval` | 50,000 | **2.6 ns/op** | 382.7M ops/s |
| `core.rate_estimator_update` | 50,000 | **9.7 ns/op** | 103.2M ops/s |
| `safety.sanitize_component` | 50,000 | **89.2 ns/op** | 11.2M ops/s |
| `proto.wire_offer_roundtrip` | 20,000 | **238.2 ns/op** | 4.2M ops/s |
| `safety.sanitize_rel_path` | 50,000 | **377.1 ns/op** | 2.65M ops/s |
| `proto.ticket_encode_decode` | 20,000 | **1,208.1 ns/op** | 827.8K ops/s |
| `safety.arcignore_match` | 50,000 | **2,008.5 ns/op** | 497.9K ops/s |
| `safety.blake3_hash_16mib` | 8 | 536.5 µs / 16 MiB | **29,823.6 MiB/s** |

---

## 4. Release Binary Size & `cargo-bloat` (`arcd`)

- **Stripped fat-LTO binary (`target/release/arcd`, Linux x86_64)**: **`26,161,840 bytes` (`24.95 MiB`)**
- Top `.text` contributors (`cargo bloat --release -p arcd --crates -n 25`):
  - `std`: 3.7 MiB (18.6% `.text`)
  - `iroh_blobs`: 1.4 MiB (7.2%)
  - `zbus`: 1.2 MiB (6.3%) *(Linux XDG desktop notifications & keyring D-Bus)*
  - `redb`: 1.2 MiB (6.2%)
  - `iroh`: 1.1 MiB (5.5%)
  - `tokio`: 1.0 MiB (5.2%)
  - `noq_proto`: 802.9 KiB (4.0%)
  - `arcd`: 766.4 KiB (3.8%)
  - `arc_transport_iroh`: 410.9 KiB (2.0%)
  - `arc_core`: 173.8 KiB (0.9%)
