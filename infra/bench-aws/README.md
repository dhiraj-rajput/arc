# Ephemeral AWS Cross-Region WAN Benchmark & Relay Guide

This kit supplements our deterministic GitHub Actions + Docker Network Lab benchmarks (`infra/netlab/bench-matrix.mjs`) with optional live cross-region internet WAN measurements (e.g., `ap-south-1` Mumbai ↔ `us-east-1` Virginia, ~230–260 ms real internet RTT) and documents low-cost/free self-hosted `iroh-relay` deployment options.

## Budget Guardrails (Keeping Spend Strictly Below a $90 Cap)

Before launching any EC2 or Lightsail resources under a $100 AWS promotional credit:

1. **Create AWS Budget Alerts** in *Billing and Cost Management → Budgets*:
   - Alert at **$20**, **$50**, and **$85** (forecasted & actual).
2. **Use the built-in safety locks in `run-aws-wan-bench.sh`**:
   - Dry-run by default unless `--confirm-aws-spend` is explicitly passed.
   - Automatic `trap` terminates both instances and deletes temporary security groups on exit or `Ctrl-C`.
   - `instance-initiated-shutdown-behavior=terminate` + `shutdown -h +90` OS dead-man switch ensures instances cannot leak even if your network drops.

## Estimated Cost

| Workload | AWS Resource | Duration / Volume | Estimated Cost |
|---|---|---|---:|
| One live cross-region WAN benchmark (`ap-south-1` ↔ `us-east-1`) | 2× `t4g.small` ARM64 + ~2 GB cross-region egress | ~30 min | **~$0.25 – $0.50** |
| Dedicated regional `iroh-relay` (optional, AWS Lightsail) | 512 MB Lightsail bundle (1 TB transfer included) | 1 month | **$3.50 – $5.00/mo** |
| Dedicated regional `iroh-relay` (zero-cost alternative) | Oracle Cloud Always Free (Ampere A1, 10 TB/mo egress) | Ongoing | **$0.00/mo** |

> [!TIP]
> Most peer-to-peer transfers over Arc upgrade to **direct QUIC hole-punched routes** (`direct · internet`) within ~1–2 seconds—so the relay only carries tiny signaling handshakes except for strict dual-symmetric-NAT or `--force-relay` sessions.

## Usage

```bash
# Preview dry-run & cost estimate
bash infra/bench-aws/run-aws-wan-bench.sh

# Launch ephemeral Mumbai <-> Virginia benchmark nodes (auto-terminated on exit)
bash infra/bench-aws/run-aws-wan-bench.sh --confirm-aws-spend
```
