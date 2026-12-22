//! Daemon configuration.

use crate::cli::CliOptions;
use arc_transport_iroh::{CongestionControllerKind, MdnsMode, NetworkMode};
use std::path::PathBuf;

/// Runtime configuration for starting an `arcd` instance.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// Network reachability mode (`LanOnly`, `Hybrid`, or `ForceRelay`).
    pub mode: NetworkMode,
    /// Optional custom relay server URLs.
    pub relay_urls: Vec<String>,
    /// Access token for the custom relays (environment or config file only).
    pub relay_token: Option<String>,
    /// List the public n0 relays after the custom ones (default `true`).
    pub public_relay_fallback: bool,
    /// Fixed local UDP port, so a router or firewall rule can target it.
    pub port: Option<u16>,
    /// Optional explicit data directory override.
    pub data_dir: Option<PathBuf>,
    /// Optional explicit IPC socket / named pipe path override.
    pub ipc_path: Option<PathBuf>,
    /// mDNS discovery and announcement mode.
    pub mdns: MdnsMode,
    /// Bind only `127.0.0.1:0` (useful for deterministic loopback tests).
    pub loopback_only: bool,
    /// Optional explicit QUIC congestion controller override (`None` uses mode default).
    pub congestion_controller: Option<CongestionControllerKind>,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            mode: NetworkMode::Hybrid,
            relay_urls: Vec::new(),
            relay_token: None,
            public_relay_fallback: true,
            port: None,
            data_dir: None,
            ipc_path: None,
            mdns: MdnsMode::Advertise,
            loopback_only: false,
            congestion_controller: None,
        }
    }
}

impl From<CliOptions> for DaemonConfig {
    fn from(opts: CliOptions) -> Self {
        let mode = if opts.force_relay {
            NetworkMode::ForceRelay
        } else if opts.lan_only {
            NetworkMode::LanOnly
        } else {
            NetworkMode::Hybrid
        };
        Self {
            mode,
            relay_urls: opts.relay_urls,
            relay_token: None,
            public_relay_fallback: opts.public_relays.unwrap_or(true),
            port: opts.port,
            data_dir: opts.data_dir,
            ipc_path: opts.ipc_path,
            mdns: if mode == NetworkMode::ForceRelay {
                MdnsMode::Off
            } else if opts.advertise {
                MdnsMode::Advertise
            } else {
                MdnsMode::ListenOnly
            },
            loopback_only: false,
            congestion_controller: opts.congestion_controller,
        }
    }
}
