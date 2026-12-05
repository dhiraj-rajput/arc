# arc-share

Fast, secure peer-to-peer file sharing over QUIC (`iroh`), shipped as a cross-platform npm CLI backed by the `arcd` Rust daemon.

## Usage

```bash
npx arc-share send ./file.bin
npx arc-share get arc1_...
npx arc-share recv
npx arc-share doctor --json
```

Requires Node.js >= 22. Zero `postinstall` scripts.
