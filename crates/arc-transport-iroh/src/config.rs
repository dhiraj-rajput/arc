//! Transport configuration: congestion control, network and mDNS modes, QUIC windows.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

/// Default QUIC per-stream receive window (`32 MiB`, ADR 0001 / ADR 0005).
pub const STREAM_RWND_32_MIB: u32 = 32 * 1024 * 1024;
/// Default QUIC connection send window (`64 MiB`, ADR 0001 / ADR 0005).
pub const SEND_WND_64_MIB: u64 = 64 * 1024 * 1024;
/// Default connection attempt timeout when dialing peers (`10s`, `E05` / `E20`).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// QUIC congestion control algorithm selection (ADR 0001 / ADR 0005).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CongestionControllerKind {
    /// CUBIC congestion control (`noq_proto::congestion::CubicConfig`, default for clean LAN).
    #[default]
    Cubic,
    /// `BBRv3` congestion control (`noq_proto::congestion::Bbr3Config`, default for hybrid/WAN & relay).
    Bbr,
}

/// Transport reachability mode (`--lan-only`, hybrid internet/relay fallback, or `--force-relay`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkMode {
    /// Offline-first LAN/loopback mode (`presets::Minimal`, relays and DNS/pkarr disabled).
    LanOnly,
    /// Hybrid mode (`presets::N0`, mDNS + N0/custom relay/DNS/pkarr).
    Hybrid,
    /// Relay-only privacy mode (`presets::N0` + `clear_ip_transports()`, mDNS disabled, `E21`).
    ForceRelay,
}

/// mDNS LAN discovery behavior (§4.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdnsMode {
    /// Do not initialize mDNS lookup.
    Off,
    /// Listen for LAN peers without announcing this endpoint (`--advertise false`).
    ListenOnly,
    /// Listen and announce this endpoint on the LAN (`--advertise true`).
    Advertise,
}

/// Configuration for [`crate::IrohTransport`].
#[derive(Clone)]
pub struct IrohConfig {
    /// Directory under which `blobs-send` and `blobs-recv` `FsStore` instances are persisted.
    pub data_dir: PathBuf,
    /// Network reachability mode (`LanOnly`, `Hybrid`, or `ForceRelay`).
    pub mode: NetworkMode,
    /// mDNS discovery and announcement mode.
    pub mdns: MdnsMode,
    /// Optional custom relay server URLs (`RelayMode::Custom`); empty uses default N0 relays.
    pub relay_urls: Vec<String>,
    /// How long a download or control dial may take to connect to its peer (`E05`, `E20`).
    pub connect_timeout: Duration,
    /// When `true`, binds only `127.0.0.1:0` (ignored in `ForceRelay`, useful for loopback tests).
    pub loopback_only: bool,
    /// When `true`, applies tuned stream receive and connection send QUIC windows.
    pub tuned_quic_windows: bool,
    /// QUIC congestion controller (`Bbr` default for `Hybrid`/`ForceRelay` WAN, `Cubic` for `LanOnly`).
    pub congestion_controller: CongestionControllerKind,
    /// QUIC stream receive window in bytes when `tuned_quic_windows` is enabled (`32 MiB` default).
    pub stream_receive_window: u32,
    /// QUIC connection send window in bytes when `tuned_quic_windows` is enabled (`64 MiB` default).
    pub send_window: u64,
    /// Optional 32-byte Ed25519 secret key binding a persistent `EndpointId` (redacted in `Debug`).
    pub secret_key: Option<[u8; 32]>,
    /// Access token sent to the custom relays in `relay_urls` (redacted in `Debug`).
    pub relay_token: Option<String>,
    /// Also list the public n0 relays after the custom ones, so a custom relay that is down
    /// or far away does not cut a peer off. Ignored when `relay_urls` is empty.
    pub public_relay_fallback: bool,
    /// Fixed local UDP port (IPv4 and IPv6) instead of a random one, so a router rule or a
    /// firewall opening can target it. `None` lets the system choose.
    pub port: Option<u16>,
}

impl fmt::Debug for IrohConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IrohConfig")
            .field("data_dir", &self.data_dir)
            .field("mode", &self.mode)
            .field("mdns", &self.mdns)
            .field("relay_urls", &self.relay_urls)
            .field("connect_timeout", &self.connect_timeout)
            .field("loopback_only", &self.loopback_only)
            .field("tuned_quic_windows", &self.tuned_quic_windows)
            .field("congestion_controller", &self.congestion_controller)
            .field("stream_receive_window", &self.stream_receive_window)
            .field("send_window", &self.send_window)
            .field(
                "secret_key",
                &self.secret_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "relay_token",
                &self.relay_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("public_relay_fallback", &self.public_relay_fallback)
            .field("port", &self.port)
            .finish()
    }
}

impl Default for IrohConfig {
    fn default() -> Self {
        Self::hybrid(".arc")
    }
}

impl IrohConfig {
    /// Creates an offline-first `--lan-only` configuration rooted at `data_dir` (CUBIC default).
    #[must_use]
    pub fn lan_only(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            mode: NetworkMode::LanOnly,
            mdns: MdnsMode::Advertise,
            relay_urls: Vec::new(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            loopback_only: false,
            tuned_quic_windows: true,
            congestion_controller: CongestionControllerKind::Cubic,
            stream_receive_window: STREAM_RWND_32_MIB,
            send_window: SEND_WND_64_MIB,
            secret_key: None,
            relay_token: None,
            public_relay_fallback: false,
            port: None,
        }
    }

    /// Creates a hybrid (mDNS + N0/custom relay/DNS) configuration rooted at `data_dir` (`BBRv3` default).
    #[must_use]
    pub fn hybrid(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            mode: NetworkMode::Hybrid,
            mdns: MdnsMode::Advertise,
            relay_urls: Vec::new(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            loopback_only: false,
            tuned_quic_windows: true,
            congestion_controller: CongestionControllerKind::Bbr,
            stream_receive_window: STREAM_RWND_32_MIB,
            send_window: SEND_WND_64_MIB,
            secret_key: None,
            relay_token: None,
            public_relay_fallback: false,
            port: None,
        }
    }

    /// Creates a relay-only `--force-relay` configuration rooted at `data_dir` (`E21`, `BBRv3` default).
    #[must_use]
    pub fn force_relay(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            mode: NetworkMode::ForceRelay,
            mdns: MdnsMode::Off,
            relay_urls: Vec::new(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            loopback_only: false,
            tuned_quic_windows: true,
            congestion_controller: CongestionControllerKind::Bbr,
            stream_receive_window: STREAM_RWND_32_MIB,
            send_window: SEND_WND_64_MIB,
            secret_key: None,
            relay_token: None,
            public_relay_fallback: false,
            port: None,
        }
    }

    /// Pins an explicit 32-byte Ed25519 secret key onto this `iroh` endpoint.
    #[must_use]
    pub const fn with_secret_key(mut self, secret_key: [u8; 32]) -> Self {
        self.secret_key = Some(secret_key);
        self
    }

    /// Attaches explicit custom relay URLs (`https://...` or `http://...`).
    #[must_use]
    pub fn with_relay_urls<I, S>(mut self, urls: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.relay_urls = urls
            .into_iter()
            .map(Into::into)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        self
    }

    /// Sets the access token for the custom relays.
    #[must_use]
    pub fn with_relay_token(mut self, token: Option<String>) -> Self {
        self.relay_token = token.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
        self
    }

    /// Adds the public n0 relays after the custom ones as a fallback.
    #[must_use]
    pub const fn with_public_relay_fallback(mut self, enabled: bool) -> Self {
        self.public_relay_fallback = enabled;
        self
    }

    /// Binds a fixed UDP port.
    #[must_use]
    pub const fn with_port(mut self, port: Option<u16>) -> Self {
        self.port = port;
        self
    }
}
