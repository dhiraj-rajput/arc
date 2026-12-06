# ADR 0001: Data Plane, Verified `iroh` 1.6 APIs, `redb` Version, and Congestion Control

> Note: the throwaway code under `spikes/` was removed after these results were recorded; it remains in git history.

- **Status:** Accepted for Phase 1–2 scaffolding (Gate G1 benchmark pending before Phase 3)
- **Date:** 2026-12-03
- **Deciders:** Arc engineering (Phase 0 Spike 1)
- **Related:** `docs/ARC-PLAN.md` §0, §3.4, §3.6, §3.9, §4.4, §4.7, §5.1, §15 (D1, D2, D9)

## Context

`docs/ARC-PLAN.md` targets `iroh` 1.x, `iroh-blobs` 0.104+, and `iroh-mdns-address-lookup` 0.6.x, and flags three Phase 0 verification items before `crates/arc-transport-iroh` (Wave 2) and `crates/arc-storage` are implemented:

1. Exact verified crate APIs in `iroh 1.6.0`, `iroh-blobs 0.105.0`, and `iroh-mdns-address-lookup 0.6.1` (replacing stale 0.35 / `quinn` / `0.104` assumptions).
2. **Decision D9:** Whether `iroh-blobs`'s `fs-store` still pulls `redb 2.6`, forcing two `redb` majors if `arc-storage` uses `redb 4.x`.
3. **Decision D2 / Congestion Control:** Whether `QuicTransportConfig` / `noq` exposes congestion controller selection (BBR vs CUBIC) and what the defaults are.

All findings below were verified directly against the resolved crate sources in `Cargo.lock` and compiled with `iroh-bench` in WSL2 (`rustc 1.96.0`, `cargo clippy -p iroh-bench --all-targets -- -D warnings`).

---

## 1. Decision D9: `redb` Major Version

`cargo tree -p iroh-blobs | grep redb` output:

```text
iroh-blobs v0.105.0
└── redb v4.6.0
```

**Finding:** `iroh-blobs 0.105.0` has already upgraded from `redb 2.6` to **`redb 4.6.0`** (`Cargo.lock`: `redb` `4.6.0`).

**Decision (D9 resolved):** `arc-storage` should pin `redb = "4"` (`4.6.0`). There is **no** dual-major `redb` binary bloat.

---

## 2. Congestion Control & `QuicTransportConfig` (`iroh 1.6.0` / `noq-proto 1.6.0`)

### Findings

1. **`noq-proto 1.6.0` exposes three congestion controllers** under `noq_proto::congestion`:
   - `CubicConfig` (`CubicConfig::default()`) — **this is the default** in `noq_proto::TransportConfig::default()` (`noq-proto-1.6.0/src/config/transport.rs`).
   - `Bbr3Config` (`Bbr3Config::default()`) — **note the struct name is `Bbr3Config`**, not `BbrConfig`.
   - `NewRenoConfig` (`NewRenoConfig::default()`).
2. **`iroh 1.6.0` re-exports traits, not config structs:**
   - `iroh::endpoint::quic` (re-exported via `iroh::endpoint`) exposes `Controller`, `ControllerFactory`, and `ControllerMetrics` from `noq_proto::congestion`.
   - `iroh` does **not** re-export `Bbr3Config`, `CubicConfig`, or `NewRenoConfig`. Downstream crates (`arc-transport-iroh`, `iroh-bench`) that construct a congestion controller factory must depend directly on `noq-proto = "1.6"` (already present in `Cargo.lock` as `1.6.0`, zero extra dependencies).
3. **`QuicTransportConfigBuilder` defaults (`noq_proto::TransportConfig::default()` + `iroh` overrides):**
   - `stream_receive_window`: `STREAM_RWND = (12_500 * 1000) / 1000 * 100 = 1_250_000` bytes (~1.19 MiB)
   - `send_window`: `8 * STREAM_RWND = 10_000_000` bytes (~9.54 MiB)
   - `receive_window`: `VarInt::MAX`
   - `enable_segmentation_offload`: `true` (GSO)
   - `keep_alive_interval`: `HEARTBEAT_INTERVAL` (overridden by `iroh`)
   - `max_concurrent_multipath_paths`, `default_path_keep_alive_interval`, `default_path_max_idle_timeout`, `max_remote_nat_traversal_addresses`, `server_handshake_migration`: set by `iroh` in `QuicTransportConfigBuilder::new()`.

### Verified Usage Snippet

```rust
use std::sync::Arc;
use iroh::endpoint::{QuicTransportConfig, VarInt};
use noq_proto::congestion::{Bbr3Config, CubicConfig};

pub fn make_transport_config(use_bbr3: bool, tuned_windows: bool) -> QuicTransportConfig {
    let mut builder = QuicTransportConfig::builder();
    if use_bbr3 {
        builder = builder.congestion_controller_factory(Arc::new(Bbr3Config::default()));
    } else {
        builder = builder.congestion_controller_factory(Arc::new(CubicConfig::default()));
    }
    if tuned_windows {
        builder = builder
            .stream_receive_window(VarInt::from_u32(32 * 1024 * 1024))
            .send_window(64 * 1024 * 1024);
    }
    builder.build()
}
```

### Decision (D2 interim)

- Keep congestion controller selectable (`default` / `cubic` / `bbr3`) in `arc-transport-iroh` and `arcd` config from Day 1.
- Defer final default choice (Decision D2) and `blobs` vs `stripe` decision (Decision D1 / Gate G1) until Phase 2 hardware LAN/Wi-Fi/netem benchmarks are executed against `iperf3` (see `docs/benchmarks/2026-12-03/phase0-spike1.md` for Phase 0 WSL2 loopback harness status).

---

## 3. Verified Crate APIs for Wave 2 (`arc-transport-iroh`)

Note on MSRV: `iroh 1.6.0`, `iroh-blobs 0.105.0`, and `iroh-mdns-address-lookup 0.6.1` declare `rust-version = "1.91"` in their crate manifests (`Cargo.toml` root workspace still declares `rust-version = "1.88"`—ensure CI toolchain is `>= 1.91`, e.g., `1.96.0` verified in WSL2).

### 3.1 `iroh 1.6.0` — `Endpoint`, `MemoryLookup`, and `Router`

- **Bind with minimal (air-gapped / loopback) or N0 preset:**

  ```rust
  use iroh::{
      Endpoint,
      address_lookup::memory::MemoryLookup,
      endpoint::{QuicTransportConfig, presets},
      protocol::Router,
  };

  // Offline / loopback / air-gapped builder:
  let ep = Endpoint::builder(presets::Minimal)
      .clear_ip_transports()                // optional: only if restricting to explicit bind_addr
      .bind_addr("127.0.0.1:0")?            // returns Result<Builder, InvalidSocketAddr>
      .transport_config(transport_cfg)      // QuicTransportConfig
      .bind()
      .await?;                              // returns Result<Endpoint, BindError>

  // Online / default preset (N0 DNS + Pkarr + default relays):
  let ep_n0 = Endpoint::builder(presets::N0)
      .transport_config(transport_cfg)
      .bind()
      .await?;
  ep_n0.online().await;
  ```
- **Manual out-of-band addressing (`MemoryLookup`, replaces old static discovery):**

  ```rust
  let lookup = MemoryLookup::new();
  lookup.add_endpoint_info(peer_endpoint_addr); // accepts EndpointAddr or EndpointInfo
  let ep = Endpoint::builder(presets::Minimal)
      .address_lookup(lookup.clone())
      .bind()
      .await?;
  ```
- **Accepting protocols with `Router`:**

  ```rust
  let router = Router::builder(ep)
      .accept(iroh_blobs::ALPN, blobs_protocol) // any T: ProtocolHandler
      .spawn();

  let id = router.endpoint().id();
  let addr = router.endpoint().addr();
  // Graceful teardown:
  router.shutdown().await?;
  ```

### 3.2 `iroh-blobs 0.105.0` — `FsStore`, `MemStore`, `BlobsProtocol`, `BlobsClient`, `Downloader`

- **Store initialization (`FsStore` and `MemStore` both `Deref<Target = iroh_blobs::api::Store>`):**

  ```rust
  use iroh_blobs::{
      BlobFormat, BlobsProtocol,
      api::{
          blobs::{AddPathOptions, ExportOptions},
          downloader::{Downloader, Shuffled},
          proto::{ExportMode, ImportMode},
      },
      store::{fs::FsStore, mem::MemStore},
  };

  let fs_store: FsStore = FsStore::load(&store_dir).await?;
  // Or in-memory (must be called inside Tokio runtime):
  let mem_store: MemStore = MemStore::new();
  ```
- **Serving blobs + provider authorization hook (`--approve`):**

  ```rust
  // Default (no request interception):
  let blobs = BlobsProtocol::new(&fs_store, None);

  // With EventSender for --approve authorization / progress / throttling:
  // iroh_blobs::provider::events::{EventSender, EventMask, ProviderMessage}
  // EventSender::new(tx, mask) where EventMask has `connected`, `get`, `get_many`, `push`, `observe`, `throttle`
  // (`RequestMode::Intercept` / `EventMask::ALL_READONLY`).
  ```
- **Importing a file on sender (`add_path` vs `add_path_with_opts`):**
  - `store.blobs().add_path(path)` defaults to `ImportMode::Copy` + `BlobFormat::Raw`.
  - For large files without double-copying, use `ImportMode::TryReference`:

  ```rust
  let tag_info = sender_store
      .blobs()
      .add_path_with_opts(AddPathOptions {
          path: src_path,
          format: BlobFormat::Raw,
          mode: ImportMode::TryReference,
      })
      .with_tag() // or .temp_tag().await
      .await?;
  // tag_info.hash: iroh_blobs::Hash
  ```
- **Downloading on receiver (`Downloader`):**

  ```rust
  let downloader = Downloader::new(&recv_store, &recv_ep);
  downloader
      .download(tag_info.hash, Shuffled::new(vec![sender_id]))
      .await?; // DownloadProgress implements IntoFuture<Output = n0_error::Result<()>>
  // Or stream progress: downloader.download(...).stream().await?
  downloader.wait_idle().await?;
  ```
- **Exporting to destination file on disk:**

  ```rust
  let exported_bytes: u64 = recv_store
      .blobs()
      .export_with_opts(ExportOptions {
          hash: tag_info.hash,
          mode: ExportMode::Copy, // or ExportMode::TryReference
          target: dst_path,
      })
      .finish()
      .await?;
  ```
- **Shutdown order:**

  ```rust
  downloader.wait_idle().await?;
  router.shutdown().await?;
  recv_ep.close().await;
  sender_store.shutdown().await?;
  recv_store.shutdown().await?;
  ```

### 3.3 `iroh-mdns-address-lookup 0.6.1` — `MdnsAddressLookup`

- **Construction & registration (must be built inside a Tokio runtime):**

  ```rust
  use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};

  // Option A: attach to Endpoint::builder directly (implements AddressLookupBuilder):
  let ep = Endpoint::builder(presets::Minimal)
      .address_lookup(MdnsAddressLookup::builder().advertise(true))
      .bind()
      .await?;

  // Option B: attach post-bind (e.g., to toggle hidden mode / subscribe to events):
  let mdns = MdnsAddressLookup::builder()
      .advertise(false) // hidden mode (ARC-PLAN.md §4.7): listen without announcing
      .build(ep.id())?;
  ep.address_lookup()?.add(mdns.clone());

  // Subscribe to LAN peer discovery events:
  // let mut events = mdns.subscribe().await; // DiscoveryEvent::Discovered { endpoint_info, .. } | Expired { endpoint_id }
  ```
- Additional `MdnsAddressLookupBuilder` methods verified: `.service_name(impl Into<String>)` (default `"irohv1"`), `.discovery_cadence(Duration)` (default `700ms`, panics on zero), `.addr_filter(AddrFilter)`.

---

## 4. Data Plane Strategy (Decision D1 — Deferred to Gate G1)

Per `docs/ARC-PLAN.md` §3.9, `arc-core` continues to abstract the data plane behind a `DataPlane` trait (`arc-plane-blobs` default in Phase 1–2; `arc-plane-stripe` fallback if `iroh-blobs` fails Gate G1 on wired/Wi-Fi/small-file/RSS targets).
