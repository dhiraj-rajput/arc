# Arc relay: deployment kit

Arc connects two computers in this order, with nothing for the end user to configure:

1. **Direct over IPv6.** If both sides have a global IPv6 address, no NAT or router is involved.
2. **Direct over IPv4**, by hole punching and automatic port mapping (UPnP, NAT-PMP, PCP). The
   daemon tries these on its own.
3. **Through a relay**, when 1 and 2 are impossible (strict NATs, blocked UDP). This is the slow
   path and is also how the two sides first find each other.

The public relays run by n0 are the built-in fallback and are rate limited, which is why transfers
across the internet crawled at about 120 KB/s. This folder lets you run **your own relay** so the
slow path is fast enough and you control it. Peers that connect directly never touch it.

`arc doctor` shows which of these applies on a machine: whether it has a global IPv6 address,
whether IPv4 is behind a NAT, which relay it is registered at and whether that relay is connected.

## What is in this folder

| File                  | Purpose                                                                                                          |
| --------------------- | ---------------------------------------------------------------------------------------------------------------- |
| `gen-relay-config.sh` | Writes `relay.toml`: access token, TLS, and a per-client rate limit **derived** from bandwidth and expected load |
| `bootstrap-vm.sh`     | On a fresh Ubuntu/Debian VM: installs Docker, generates the config, starts the relay                             |
| `docker-compose.yml`  | The same container as a compose file (uses a `relay.toml` you generate)                                          |
| `relay.example.toml`  | What the generator produces, for reading                                                                         |
| `relay.local.toml`    | HTTP-only relay for tests on one machine                                                                         |
| `measure-relay.mjs`   | Throughput test of two daemons forced through a relay                                                            |

## Ports (security group / firewall)

| Port       | Why                                                                                      |
| ---------- | ---------------------------------------------------------------------------------------- |
| `80/tcp`   | Let's Encrypt certificate challenge and health check                                     |
| `443/tcp`  | The relay itself (HTTPS and WebSocket)                                                   |
| `7842/udp` | QUIC address discovery: lets clients learn their public address, which direct paths need |

## Deploy on AWS (step by step)

Do this once per region. Two regions (for example **Mumbai `ap-south-1`** and **N. Virginia
`us-east-1`**) give peers on different continents a nearby relay. Nothing below was run by the Arc
authors against a real AWS account: see "What only a real VM can verify".

Lightsail is the simplest (fixed monthly price, static IP, firewall in the same screen). EC2 works
the same with a security group and an Elastic IP.

1. **Create the VM.** Lightsail: Create instance, pick the region, platform Linux/Unix, blueprint
   _OS only, Ubuntu 24.04 LTS_, and a plan with at least 1 GB RAM. EC2 equivalent: Ubuntu 24.04,
   `t3.small` or larger.
2. **Give it a static IP.** Lightsail: Networking, Create static IP, attach to the instance. EC2:
   allocate and associate an Elastic IP. An IP that changes breaks every client.
3. **Open the ports.** Lightsail: instance, Networking, IPv4 Firewall (and IPv6 Firewall), add
   `HTTP 80/tcp`, `HTTPS 443/tcp`, and a custom rule `UDP 7842`. EC2: add the same three rules to
   the security group. Keep `22/tcp` limited to your own address.
4. **Point a name at it.** In your DNS provider create an `A` record (and `AAAA` if the VM has
   IPv6), for example `relay-in.example.org` for Mumbai and `relay-us.example.org` for Virginia.
   Wait until `nslookup relay-in.example.org` shows the static IP. The certificate cannot be issued
   before that.
5. **Copy this folder to the VM and run the bootstrap.** From your computer:

   ```bash
   scp -r infra/relay ubuntu@relay-in.example.org:~/relay
   ssh ubuntu@relay-in.example.org
   cd ~/relay && sudo ./bootstrap-vm.sh --hostname relay-in.example.org \
        --contact you@example.org --bandwidth-mbps 500 --concurrent 8
   ```

   It prints an **access token once**. Keep it; it is also in `/opt/arc-relay/relay.toml` (root only).
6. **Check it.** From another computer: `curl -i https://relay-in.example.org/` should answer over
   HTTPS with a valid certificate (the first request can take a few seconds while Let's Encrypt
   issues it). `docker logs arc-iroh-relay` on the VM shows certificate and listener messages.
7. **Repeat for the second region** with its own name; use a different token or the same one.

### Oracle Cloud Always Free (alternative)

Oracle Cloud Infrastructure (OCI) offers Always Free compute instances (up to 4 Ampere ARM OCPUs,
24 GB RAM, and 10 TB/month outbound data transfer) that are well suited to running a low-cost relay:

1. Create an Ubuntu 24.04 VM (`VM.Standard.A1.Flex` or `VM.Standard.E2.1.Micro`) with a reserved
   public IPv4 address (and optional IPv6).
2. Add ingress rules for `80/tcp`, `443/tcp`, and `7842/udp` in the VCN Security List **and** allow
   them in the instance's `iptables`/`ufw` rules (OCI Ubuntu images block non-SSH ports in host
   `iptables` by default).
3. Point your DNS `A` (and `AAAA`) record at the reserved IP, copy this folder to the VM, and run
   `sudo ./bootstrap-vm.sh --hostname <host> --contact <email> --bandwidth-mbps 500 --concurrent 8`.

### Any other VPS

Same steps: any Linux VPS with a static public IPv4 address, ports 80/tcp, 443/tcp and 7842/udp
reachable, and a DNS name pointing at it. The bootstrap script targets Ubuntu/Debian (`apt`). On
another distribution install Docker yourself, run `gen-relay-config.sh` and start the container
with the `docker run` line from `bootstrap-vm.sh`. A relay needs about 1 vCPU and 1 GB RAM; the
limit is network bandwidth, not CPU.

## How the rate limit is chosen

`gen-relay-config.sh` computes the per-client limit instead of using a fixed number:

```
per-client limit = bandwidth / expected concurrent relayed transfers
```

`--bandwidth-mbps 500 --concurrent 8` gives 62 Mbit/s (7,812,500 bytes/s) per client with a burst
of twice that. `--concurrent 0` or `--bandwidth-mbps 0` writes no limit at all. Without a limit one
transfer can take the whole uplink; with a limit that is too low, transfers are slower than the VM
could carry. Re-run the script when the VM size or your expected load changes. Most transfers are
direct, so `--concurrent` counts only the ones that cannot be.

## Access control

By default the generator refuses to write a public relay without access control. Clients must send
the token, otherwise the relay rejects them (iroh-relay `access.shared_token`). Other modes
supported by iroh-relay, which you can add to `relay.toml` by hand: an allowlist or denylist of
endpoint IDs, or an HTTP callback that decides per client (`access.http`).

Be aware of what a shared token is: anyone who has it can use your bandwidth, and a token baked
into software you distribute can be extracted. It keeps strangers and scanners off the relay; it
does not stop a determined user. If abuse shows up, rotate the token (delete
`/opt/arc-relay/relay.toml`, re-run the bootstrap, ship the new token) or move to `access.http`.

## Telling Arc about the relay (no per-user setup)

Arc keeps a list: **your relay first, the public n0 relays after it as a fallback**, so a user is
never cut off if your VM is down. The daemon reads, in this order, the command line, environment
variables, then `config.json` in its data directory:

| Setting                   | Flag                                       | Environment                       | `config.json` key |
| ------------------------- | ------------------------------------------ | --------------------------------- | ----------------- |
| relay URL(s), repeatable  | `--relay-url https://relay-in.example.org` | `ARC_RELAY_URL` (comma separated) | `relay_urls`      |
| access token              | none (do not put secrets in command lines) | `ARC_RELAY_TOKEN`                 | `relay_token`     |
| public relays as fallback | `--no-public-relays`                       | `ARC_PUBLIC_RELAYS=off`           | `public_relays`   |
| fixed UDP port            | `--port 7842`                              | `ARC_PORT`                        | `port`            |

Example `config.json` (put it in the data directory, or ship it with the installer so end users do
nothing):

```json
{
  "relay_urls": ["https://relay-in.example.org", "https://relay-us.example.org"],
  "relay_token": "the-token-from-bootstrap",
  "public_relays": true
}
```

The token is sent only to your own relays, never to the public ones. The daemon connects to the
relay with the lowest latency, so listing a Mumbai and a Virginia relay lets each user land on the
closer one. Verify with `arc doctor`: the `relay` line shows `home=<url> (connected)`.

## Costs (not verified)

These are from general knowledge, **not checked against AWS's pricing pages**. Look at the current
Lightsail and EC2 data-transfer pricing before relying on them:

- A relay forwards every byte of a relayed transfer: bytes in, bytes out. Providers generally
  charge for outbound traffic, so each relayed gigabyte is billed about once.
- Lightsail plans bundle a monthly transfer allowance and charge per GB beyond it. EC2 charges per
  GB out to the internet after a small free tier, which at typical rates makes a heavily used relay
  cost more than a Lightsail plan.
- Transfers that go direct (IPv6, hole punching) cost nothing here. Every user who gets IPv6 or a
  working port mapping is a user who does not use the relay.

**When the credits end**: keep one small Lightsail or similar VPS per region with its bundled
transfer; set `--concurrent` lower so a single client cannot burn the allowance; add a billing
alarm in AWS Budgets; if relayed traffic grows beyond what you want to pay for, drop a region, tighten the
rate limit, or move to a provider with cheaper or unmetered bandwidth (the kit runs unchanged on any
Linux VPS). Opening a UDP port on the router (`--port`) or IPv6 on both sides removes load from the
relay entirely.

## Local relay on one machine (tests, no TLS)

```bash
./gen-relay-config.sh --local 3340 --generate-token --out /tmp/relay.toml   # prints a token
iroh-relay -c /tmp/relay.toml
ARC_RELAY_URL=http://127.0.0.1:3340 ARC_RELAY_TOKEN=<token> ARC_PUBLIC_RELAYS=off arc daemon start --force-relay
```

Never expose this configuration to the internet: it has no TLS.

## What was verified, and what only a real VM can verify

### Measured (Codespace, 2026-12-06)

Both daemons ran on the same Linux Codespace, forced through a relay with `--force-relay`, release
build of `arcd`, a 256 MiB random file, `node infra/relay/measure-relay.mjs`:

| Relay                                                                                                              | Result                                              |
| ------------------------------------------------------------------------------------------------------------------ | --------------------------------------------------- |
| Own relay: `iroh-relay` 1.6.0 started from `gen-relay-config.sh --local` (HTTP, access token, no per-client limit) | 256 MiB in 6.1 s, **about 42 MiB/s** (43,000 KiB/s) |
| Public n0 relay (the daemon registered at `aps1-1.relay.n0.iroh.link`, 52 ms away)                                 | 4 MiB in 34.5 s, **119 KiB/s**                      |

The public relay result matches the roughly 120 KB/s seen between a laptop and a Codespace, even
though both ends here are on the same fast network and the relay is 52 ms away. So the limit is
the public relay's own per-client throttle, not the users' connections, and an own relay with a
derived limit removes it. The own-relay number is a loopback relay with no network in between: it
shows what the daemon and relay code can do, not what a VM on the internet will deliver, which is
capped by that VM's bandwidth and the distance to it.

Also checked in the same run: a daemon that does not present the token is refused by the relay
(`arc doctor` shows `not connected: Failed to connect to relay server`), and one that does present
it reports `home=... (connected), access_token=set`.

### What only a real VM can verify

Not tested by the Arc authors, because it needs an AWS account, a domain and a public address:

- `bootstrap-vm.sh` on Ubuntu with Docker from `apt`, and pulling `n0computer/iroh-relay:v1.6.0`
  (the tag exists on Docker Hub as of 2026-12-06, checked through the Docker Hub API).
- Let's Encrypt issuing the certificate (needs DNS pointing at the VM and ports 80 and 443 open).
- The security group or Lightsail firewall rules, including `7842/udp`.
- Real throughput between continents, relay latency to Mumbai and Virginia, and whether your own
  networks block UDP.
- AWS data-transfer prices (see Costs).
- A hole-punched or IPv6 direct path between two real machines on different networks. In the
  Codespace both daemons share one host, so the direct paths are only exercised on one machine.
