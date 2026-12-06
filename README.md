# Arc

Send files directly between your own machines, or to anyone you give a ticket. Transfers are
encrypted end to end over QUIC ([iroh](https://github.com/n0-computer/iroh)), verified with BLAKE3
while they arrive, and can be paused, resumed and re-checked later.

Arc is a Rust daemon (`arcd`) that does all the networking, and a Node command line client (`arc`)
that talks to it over a local socket.

**Status: pre-release.** Nothing is published yet. What works, what does not and what comes next is
tracked in [docs/STATUS.md](docs/STATUS.md). The design is in [docs/ARC-PLAN.md](docs/ARC-PLAN.md).

## Build and run from source

Needs Rust (stable, 1.91 or newer), Node 22 or newer and [Bun](https://bun.sh). The repository has a
dev container for GitHub Codespaces or VS Code.

```bash
bun install --frozen-lockfile
bun run build
cargo build --release -p arcd
export ARC_DAEMON_BIN="$PWD/target/release/arcd"
alias arc="node $PWD/packages/arc-share/dist/cli.js"

arc doctor
```

On a headless machine with no unlocked OS keyring, set `ARC_KEY_PASSPHRASE` to encrypt the
identity key on disk. `ARC_INSECURE_DEV_KEY=1` is for throwaway test setups only.

## Everyday use

One-off transfer with a ticket:

```bash
arc send ./photos ./notes.txt      # prints a ticket starting with arc1_
arc get <ticket> --out ~/Downloads # on the other machine
```

Paired contacts, no tickets:

```bash
arc pair                           # machine A: shows a code
arc pair <code>                    # machine B: both sides then compare the security words
arc pair status                    # machine A
arc pair confirm <session-id>      # machine A
arc send ./report.pdf --to <peer>  # machine A
arc recv                           # machine B: asks before accepting
```

Run `arc --help` for every command and the exit codes. Add `--json` for machine-readable output,
and `--lan-only`, `--force-relay` or `--relay-url` to choose the network mode of the daemon.
To host your own relay, see [infra/relay/README.md](infra/relay/README.md).

## Environment variables

| Variable               | Purpose                                             |
| ---------------------- | --------------------------------------------------- |
| `ARC_DAEMON_BIN`       | Path of the `arcd` binary to start                  |
| `ARC_DATA_DIR`         | Where the daemon keeps its identity and database    |
| `ARC_IPC_PATH`         | Local socket or named pipe shared by CLI and daemon |
| `ARC_DISPLAY_NAME`     | Name shown to peers while pairing                   |
| `ARC_KEY_PASSPHRASE`   | Passphrase for the encrypted identity keyfile       |
| `ARC_INSECURE_DEV_KEY` | `1` allows an unprotected development key           |
| `ARC_NO_UPDATE_CHECK`  | Turns off the update notice                         |

## Repository layout

| Path                               | Contents                                                              |
| ---------------------------------- | --------------------------------------------------------------------- |
| `crates/arc-proto`                 | Wire messages and tickets                                             |
| `crates/arc-core`                  | Transfer engine, offers and policy; no networking dependencies        |
| `crates/arc-transport-iroh`        | Networking and file transfer over iroh                                |
| `crates/arc-safety`                | Path sanitising, safe publishing, disk and terminal safety            |
| `crates/arc-identity`              | Keys, key storage, pairing and trust                                  |
| `crates/arc-storage`               | The daemon's database                                                 |
| `crates/arc-notify`                | Desktop and push notifications                                        |
| `crates/arc-ipc`                   | Local protocol between CLI and daemon; generates the TypeScript types |
| `crates/arcd`                      | The daemon                                                            |
| `crates/arc-bench`, `crates/xtask` | Benchmarks and network scenarios                                      |
| `packages/arc-share`               | The `arc` command line client                                         |
| `scripts`                          | End-to-end test and packaging scripts                                 |
| `infra`                            | Relay deployment and network test image                               |
| `docs`                             | Plan, status, decision records and benchmark results                  |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
