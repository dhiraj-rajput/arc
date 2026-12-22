//! CLI argument parsing for `arcd`.

use std::path::PathBuf;

use anyhow::{anyhow, bail};
use arc_transport_iroh::CongestionControllerKind;

/// Parsed daemon configuration flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliOptions {
    /// Run offline-first (`presets::Minimal`, relays disabled).
    pub lan_only: bool,
    /// Require relay-only mode (`clear_ip_transports()`, mDNS disabled, `E21`).
    pub force_relay: bool,
    /// Optional explicit custom relay URLs.
    pub relay_urls: Vec<String>,
    /// Optional explicit data directory override.
    pub data_dir: Option<PathBuf>,
    /// Optional explicit local IPC socket / named pipe path override.
    pub ipc_path: Option<PathBuf>,
    /// Whether to advertise this node via mDNS.
    pub advertise: bool,
    /// Fixed local UDP port (`--port`).
    pub port: Option<u16>,
    /// `Some(false)` after `--no-public-relays`: do not list the public n0 relays.
    pub public_relays: Option<bool>,
    /// Optional explicit QUIC congestion controller override (`--cc cubic|bbr`).
    pub congestion_controller: Option<CongestionControllerKind>,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            lan_only: false,
            force_relay: false,
            relay_urls: Vec::new(),
            data_dir: None,
            ipc_path: None,
            advertise: true,
            port: None,
            public_relays: None,
            congestion_controller: None,
        }
    }
}

/// Top-level CLI action resolved from process arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    /// Print daemon version and exit.
    Version,
    /// Print CLI usage and exit.
    Help,
    /// Start the daemon with parsed options.
    Run(CliOptions),
}

/// Parses `arcd` command-line arguments (excluding `argv[0]`).
pub fn parse_args<I>(args: I) -> anyhow::Result<CliAction>
where
    I: IntoIterator<Item = String>,
{
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter();

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--version" | "-V" => return Ok(CliAction::Version),
            "--help" | "-h" => return Ok(CliAction::Help),
            "--lan-only" => {
                opts.lan_only = true;
            }
            "--force-relay" => {
                opts.force_relay = true;
            }
            "--relay-url" => {
                let val = iter
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --relay-url"))?;
                opts.relay_urls.push(validate_relay_url(&val)?);
            }
            "--no-public-relays" => {
                opts.public_relays = Some(false);
            }
            "--port" => {
                let val = iter
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --port"))?;
                opts.port = Some(parse_port(&val)?);
            }
            "--data-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --data-dir"))?;
                if val.trim().is_empty() {
                    bail!("--data-dir must not be empty");
                }
                opts.data_dir = Some(PathBuf::from(val));
            }
            "--ipc-path" => {
                let val = iter
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --ipc-path"))?;
                if val.trim().is_empty() {
                    bail!("--ipc-path must not be empty");
                }
                opts.ipc_path = Some(PathBuf::from(val));
            }
            "--advertise" => {
                let val = iter
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --advertise"))?;
                opts.advertise = parse_bool(&val, "--advertise")?;
            }
            "--cc" => {
                let val = iter
                    .next()
                    .ok_or_else(|| anyhow!("missing value for --cc"))?;
                opts.congestion_controller = Some(parse_cc(&val)?);
            }
            _ => {
                if let Some(val) = arg.strip_prefix("--lan-only=") {
                    opts.lan_only = parse_bool(val, "--lan-only")?;
                } else if let Some(val) = arg.strip_prefix("--force-relay=") {
                    opts.force_relay = parse_bool(val, "--force-relay")?;
                } else if let Some(val) = arg.strip_prefix("--relay-url=") {
                    opts.relay_urls.push(validate_relay_url(val)?);
                } else if let Some(val) = arg.strip_prefix("--port=") {
                    opts.port = Some(parse_port(val)?);
                } else if let Some(val) = arg.strip_prefix("--data-dir=") {
                    if val.trim().is_empty() {
                        bail!("--data-dir must not be empty");
                    }
                    opts.data_dir = Some(PathBuf::from(val));
                } else if let Some(val) = arg.strip_prefix("--ipc-path=") {
                    if val.trim().is_empty() {
                        bail!("--ipc-path must not be empty");
                    }
                    opts.ipc_path = Some(PathBuf::from(val));
                } else if let Some(val) = arg.strip_prefix("--advertise=") {
                    opts.advertise = parse_bool(val, "--advertise")?;
                } else if let Some(val) = arg.strip_prefix("--cc=") {
                    opts.congestion_controller = Some(parse_cc(val)?);
                } else {
                    bail!("unknown flag `{arg}` (pass --help for usage)");
                }
            }
        }
    }

    if opts.lan_only && opts.force_relay {
        bail!("--lan-only and --force-relay cannot be combined");
    }

    Ok(CliAction::Run(opts))
}

/// Returns human-readable usage text for `arcd`.
#[must_use]
pub const fn usage_text() -> &'static str {
    "Usage: arcd [--version] [--lan-only] [--force-relay] [--relay-url <url>] [--no-public-relays] [--port <udp-port>] [--cc <cubic|bbr>] [--data-dir <dir>] [--ipc-path <path>] [--advertise <true|false>]"
}

fn validate_relay_url(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("--relay-url must not be empty");
    }
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        bail!("--relay-url `{trimmed}` must begin with https:// or http://");
    }
    Ok(trimmed.to_owned())
}

fn parse_port(raw: &str) -> anyhow::Result<u16> {
    match raw.trim().parse::<u16>() {
        Ok(port) if port != 0 => Ok(port),
        _ => bail!("invalid --port `{raw}` (expected 1-65535)"),
    }
}

fn parse_bool(raw: &str, flag: &str) -> anyhow::Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        _ => bail!("invalid boolean value `{raw}` for {flag} (expected true|false)"),
    }
}

fn parse_cc(raw: &str) -> anyhow::Result<CongestionControllerKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cubic" => Ok(CongestionControllerKind::Cubic),
        "bbr" => Ok(CongestionControllerKind::Bbr),
        _ => bail!("invalid --cc `{raw}` (expected cubic|bbr)"),
    }
}
