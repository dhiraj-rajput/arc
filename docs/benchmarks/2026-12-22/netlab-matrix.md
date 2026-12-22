# Arc Docker Netlab Comparative Benchmark Report

- Generated: `2026-12-22T10:49:11.611Z`
- Binary dir: `/home/runner/work/arc/arc/target/release`

| Profile | Condition | Payload | iperf3 TCP (MB/s) | rsync TCP (MB/s) | Arc BBRv3 (MB/s) | Arc CUBIC (MB/s) | Arc Route | Arc vs rsync |
|---|---|---:|---:|---:|---:|---:|---|---:|
| Clean LAN (Offline mDNS) | 0 ms RTT, 0% loss | 64 MiB | 5423.21 | 353.20 | 110.38 | 146.53 | `unknown` | 0.31× |
| Transatlantic WAN | 120 ms RTT, 0.1% loss | 16 MiB | 21.19 | 4.76 | 30.03 | 29.72 | `unknown` | 6.31× |
| Intercontinental WAN (US↔IN) | 240 ms RTT, 0.5% loss | 8 MiB | 0.84 | 0.28 | 11.52 | 11.21 | `unknown` | 41.14× |
| Lossy Wi-Fi / Mobile | 40 ms RTT, 2.0% loss, 50 Mbps | 8 MiB | 0.49 | 0.34 | 23.59 | 23.75 | `unknown` | 69.38× |

### LAN Small-Files Collection (500 × 4 KiB)
- Arc transfer median: **7.59 MB/s** (E2E **4.28 MB/s**)
