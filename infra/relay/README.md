# Self-Hosted Arc Relay (`n0computer/iroh-relay`)

Minimal hardened deployment using the official Alpine-based `n0computer/iroh-relay:v1.5.0` image (~14.7 MB compressed).

## Ports

| Port / Proto | Purpose |
|---|---|
| `80/tcp` | HTTP health checks & Let's Encrypt ACME challenge |
| `443/tcp` | Encrypted relay HTTPS / WebSocket fallback (`E16`) |
| `7842/tcp+udp` | QUIC address discovery / STUN-like endpoint verification |

## Quick Start (Production ACME TLS)

1. Point DNS `relay.example.org` to your host.
2. Edit `hostname` and `contact` in `relay.toml`.
3. Launch with read-only rootfs and `128 MiB` memory limit:
   ```bash
   docker compose -f infra/relay/docker-compose.yml up -d
   ```
4. Verify health:
   ```bash
   curl --noproxy '*' --fail --show-error https://relay.example.org
   ```

## Rate-Limit Tuning (`L08`)

`relay.toml` configures:
- `[limits]` (`accept_conn_limit = 50.0`, `accept_conn_burst = 25`) to bound incoming connection churn.
- `[limits.client.rx]` (`bytes_per_second = 5000000`, `max_burst_bytes = 10000000`) to throttle noisy clients gracefully without dropping well-behaved transfers.

## Pointing `arc` at Your Relay

```bash
arc daemon start --relay-url https://relay.example.org
arc send ./archive.tar.zst --force-relay --relay-url https://relay.example.org
```

## Local relay without TLS

`relay.local.toml` runs an HTTP-only relay for offline experiments (no certificates, never expose it publicly):

```bash
iroh-relay -c infra/relay/relay.local.toml
arc daemon start --relay-url http://127.0.0.1:3340
```
