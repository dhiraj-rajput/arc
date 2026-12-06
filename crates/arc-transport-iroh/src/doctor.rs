//! Factual network diagnostics for `arc doctor` (`arc_core::Transport::doctor_probe`, §5.5).
//!
//! Reports only facts Arc can directly observe (bound sockets, IPv4/IPv6 availability,
//! outbound UDP bindability, mDNS state, relay TCP reachability, platform GSO/GRO capabilities,
//! and optional test peer path) without guessing NAT types.

use std::collections::BTreeSet;
use std::net::{IpAddr, UdpSocket};
use std::time::{Duration, Instant};

use arc_core::{EndpointId, ProbeCheck, ProbeStatus};
use iroh::{Endpoint, Watcher as _};

use crate::NetworkMode;
use crate::path_telemetry::{classify_interface_addrs, path_telemetry};

const RELAY_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_RELAYS_TO_PROBE: usize = 4;

/// Observed mDNS address lookup initialization state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MdnsState {
    /// mDNS lookup bound and attached to the endpoint.
    Bound { advertise: bool },
    /// mDNS lookup disabled by configuration.
    Disabled,
    /// mDNS bind failed in this environment (e.g. restricted container multicast).
    BindFailed(String),
}

/// Settings the probe reports on, besides what the endpoint itself knows.
pub(crate) struct DoctorSettings<'a> {
    pub(crate) mode: NetworkMode,
    pub(crate) configured_relays: &'a [String],
    pub(crate) relay_token_set: bool,
    pub(crate) public_relay_fallback: bool,
    pub(crate) port: Option<u16>,
}

pub(crate) async fn run_doctor_probe(
    endpoint: &Endpoint,
    mdns_state: &MdnsState,
    settings: &DoctorSettings<'_>,
    test_peer: Option<EndpointId>,
) -> Vec<ProbeCheck> {
    let mode = settings.mode;
    let bound = endpoint.bound_sockets();
    let addr = endpoint.addr();

    let mut checks = vec![
        check_endpoint(endpoint, mode, &bound),
        check_interfaces(&addr, &bound),
        check_outbound_udp(mode),
        check_mdns(mdns_state, mode),
        check_relay(endpoint, &addr, settings).await,
        check_direct_path(settings),
        check_udp_gso_gro(),
    ];

    if let Some(peer) = test_peer {
        checks.push(check_test_peer(endpoint, peer).await);
    }

    checks
}

fn check_endpoint(
    endpoint: &Endpoint,
    mode: NetworkMode,
    bound: &[std::net::SocketAddr],
) -> ProbeCheck {
    let mode_label = mode_name(mode);
    let status = if bound.is_empty() && mode != NetworkMode::ForceRelay {
        ProbeStatus::Fail
    } else {
        ProbeStatus::Ok
    };
    let bound_list: Vec<String> = bound.iter().map(ToString::to_string).collect();
    let detail = if mode == NetworkMode::ForceRelay {
        format!(
            "id={}, mode={mode_label}, sockets=[none (relay-only)], alpns=[arc/1, iroh-blobs]",
            endpoint.id().fmt_short()
        )
    } else if bound_list.is_empty() {
        format!(
            "id={}, mode={mode_label}, no bound UDP sockets",
            endpoint.id().fmt_short()
        )
    } else {
        format!(
            "id={}, mode={mode_label}, sockets=[{}], alpns=[arc/1, iroh-blobs]",
            endpoint.id().fmt_short(),
            bound_list.join(", ")
        )
    };
    ProbeCheck {
        name: "endpoint".to_owned(),
        status,
        detail,
    }
}

fn check_interfaces(addr: &iroh::EndpointAddr, bound: &[std::net::SocketAddr]) -> ProbeCheck {
    let mut all_ips: Vec<IpAddr> = addr.ip_addrs().map(std::net::SocketAddr::ip).collect();
    if all_ips.is_empty() {
        all_ips.extend(bound.iter().map(std::net::SocketAddr::ip));
    }
    let summary = classify_interface_addrs(&all_ips);

    let ipv4_addrs: Vec<String> = addr
        .ip_addrs()
        .filter(|a| a.is_ipv4())
        .chain(
            bound
                .iter()
                .filter(|_| !addr.ip_addrs().any(std::net::SocketAddr::is_ipv4))
                .filter(|b| b.is_ipv4()),
        )
        .map(ToString::to_string)
        .collect();
    let ipv6_addrs: Vec<String> = addr
        .ip_addrs()
        .filter(|a| a.is_ipv6())
        .chain(
            bound
                .iter()
                .filter(|_| !addr.ip_addrs().any(std::net::SocketAddr::is_ipv6))
                .filter(|b| b.is_ipv6()),
        )
        .map(ToString::to_string)
        .collect();

    let ipv4_udp_ok = UdpSocket::bind("0.0.0.0:0").is_ok();
    let ipv6_udp_ok = UdpSocket::bind("[::]:0").is_ok();
    let status = if ipv4_udp_ok || ipv6_udp_ok {
        ProbeStatus::Ok
    } else {
        ProbeStatus::Fail
    };

    ProbeCheck {
        name: "interfaces".to_owned(),
        status,
        detail: format!(
            "ipv4_udp={}, ipv6_udp={}, observed_v4=[{}], observed_v6=[{}], classes=(lan:{}, public:{}, virtual:{}, loopback:{})",
            ipv4_udp_ok,
            ipv6_udp_ok,
            ipv4_addrs.join(", "),
            ipv6_addrs.join(", "),
            summary.lan.len(),
            summary.public.len(),
            summary.virtual_overlay.len(),
            summary.loopback.len()
        ),
    }
}

fn check_outbound_udp(mode: NetworkMode) -> ProbeCheck {
    if mode == NetworkMode::ForceRelay {
        return ProbeCheck {
            name: "outbound_udp".to_owned(),
            status: ProbeStatus::Ok,
            detail: "skipped (--force-relay keeps IP transports disabled)".to_owned(),
        };
    }

    let v4 = UdpSocket::bind("0.0.0.0:0").and_then(|s| {
        s.set_nonblocking(true)?;
        s.local_addr()
    });
    let v6 = UdpSocket::bind("[::]:0").and_then(|s| {
        s.set_nonblocking(true)?;
        s.local_addr()
    });

    match (v4, v6) {
        (Ok(a4), Ok(a6)) => ProbeCheck {
            name: "outbound_udp".to_owned(),
            status: ProbeStatus::Ok,
            detail: format!("udp sockets bindable (v4={a4}, v6={a6})"),
        },
        (Ok(a4), Err(_)) => ProbeCheck {
            name: "outbound_udp".to_owned(),
            status: ProbeStatus::Ok,
            detail: format!("udp v4 bindable ({a4}); v6 unavailable"),
        },
        (Err(_), Ok(a6)) => ProbeCheck {
            name: "outbound_udp".to_owned(),
            status: ProbeStatus::Ok,
            detail: format!("udp v6 bindable ({a6}); v4 unavailable"),
        },
        (Err(e4), Err(e6)) => ProbeCheck {
            name: "outbound_udp".to_owned(),
            status: ProbeStatus::Warn,
            detail: format!(
                "UDP sockets failed to bind (v4={e4}, v6={e6}); HTTPS relay fallback may be required"
            ),
        },
    }
}

fn check_mdns(mdns_state: &MdnsState, mode: NetworkMode) -> ProbeCheck {
    if mode == NetworkMode::ForceRelay {
        return ProbeCheck {
            name: "mdns".to_owned(),
            status: ProbeStatus::Ok,
            detail: "disabled (--force-relay suppresses LAN discovery)".to_owned(),
        };
    }

    match mdns_state {
        MdnsState::Bound { advertise } => ProbeCheck {
            name: "mdns".to_owned(),
            status: ProbeStatus::Ok,
            detail: format!("bound (advertise={advertise})"),
        },
        MdnsState::Disabled => ProbeCheck {
            name: "mdns".to_owned(),
            status: ProbeStatus::Warn,
            detail: "disabled by configuration (manual arc1_ tickets still work)".to_owned(),
        },
        MdnsState::BindFailed(err) => ProbeCheck {
            name: "mdns".to_owned(),
            status: ProbeStatus::Warn,
            detail: format!(
                "unavailable ({err}); if LAN peers are on isolated VLANs use manual `arc get <ticket>`"
            ),
        },
    }
}

async fn check_relay(
    endpoint: &Endpoint,
    addr: &iroh::EndpointAddr,
    settings: &DoctorSettings<'_>,
) -> ProbeCheck {
    let mode = settings.mode;
    let configured_relays = settings.configured_relays;
    if mode == NetworkMode::LanOnly {
        return ProbeCheck {
            name: "relay".to_owned(),
            status: ProbeStatus::Ok,
            detail: "disabled (lan-only / presets::Minimal)".to_owned(),
        };
    }

    let mut relays = BTreeSet::new();
    for raw in configured_relays {
        relays.insert(raw.trim_end_matches('/').to_owned());
    }
    for url in addr.relay_urls() {
        relays.insert(url.to_string().trim_end_matches('/').to_owned());
    }

    if relays.is_empty() {
        return ProbeCheck {
            name: "relay".to_owned(),
            status: if mode == NetworkMode::ForceRelay {
                ProbeStatus::Fail
            } else {
                ProbeStatus::Warn
            },
            detail: format!(
                "{} mode (no relay URL observed or configured yet)",
                mode_name(mode)
            ),
        };
    }

    let mut reports = Vec::new();
    let mut reachable_count = 0usize;
    for raw_url in relays.into_iter().take(MAX_RELAYS_TO_PROBE) {
        let Some(host_port) = parse_relay_host_port(&raw_url) else {
            reports.push(format!("{raw_url}=invalid-url"));
            continue;
        };
        let started = Instant::now();
        match tokio::time::timeout(
            RELAY_PROBE_TIMEOUT,
            tokio::net::TcpStream::connect(&host_port),
        )
        .await
        {
            Ok(Ok(_stream)) => {
                reachable_count = reachable_count.saturating_add(1);
                let ms = started.elapsed().as_millis();
                reports.push(format!("{raw_url}=reachable({ms}ms)"));
            }
            Ok(Err(err)) => {
                reports.push(format!("{raw_url}=unreachable({err})"));
            }
            Err(_) => {
                reports.push(format!(
                    "{raw_url}=timeout({}s)",
                    RELAY_PROBE_TIMEOUT.as_secs()
                ));
            }
        }
    }

    let status = if reachable_count > 0 {
        ProbeStatus::Ok
    } else if mode == NetworkMode::ForceRelay {
        ProbeStatus::Fail
    } else {
        ProbeStatus::Warn
    };

    ProbeCheck {
        name: "relay".to_owned(),
        status,
        detail: format!(
            "mode={}, home={}, own_relays={}{}{}, relays=[{}]",
            mode_name(mode),
            home_relay_summary(endpoint),
            configured_relays.len(),
            if configured_relays.is_empty() {
                String::new()
            } else if settings.relay_token_set {
                ", access_token=set".to_owned()
            } else {
                ", access_token=none".to_owned()
            },
            if !configured_relays.is_empty() && settings.public_relay_fallback {
                ", public_fallback=on"
            } else {
                ""
            },
            reports.join(", ")
        ),
    }
}

/// The relay this endpoint is registered at, and whether it is connected.
fn home_relay_summary(endpoint: &Endpoint) -> String {
    let status = endpoint.home_relay_status().get();
    let Some(home) = status.first() else {
        return "none yet".to_owned();
    };
    if home.is_connected() {
        format!("{} (connected)", home.url())
    } else if let Some(err) = home.last_error() {
        format!("{} (not connected: {err})", home.url())
    } else {
        format!("{} (connecting)", home.url())
    }
}

/// What kind of address the host would present to a peer on the internet, found without
/// sending any packet: a UDP `connect` only asks the kernel which route and source address
/// it would use.
fn local_source_addr(remote: &str) -> Option<IpAddr> {
    let bind = if remote.starts_with('[') {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let socket = UdpSocket::bind(bind).ok()?;
    socket.connect(remote).ok()?;
    socket.local_addr().ok().map(|a| a.ip())
}

/// A routable IPv6 address: not loopback, link-local, unique-local or documentation.
fn is_global_v6(ip: std::net::Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    !(ip.is_unspecified()
        || ip.is_loopback()
        || first & 0xffc0 == 0xfe80
        || first & 0xfe00 == 0xfc00
        || first == 0x2001 && ip.segments()[1] == 0x0db8)
}

/// Private, carrier-grade NAT (100.64/10) or link-local IPv4: the host is behind a NAT.
fn is_nat_v4(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_private() || ip.is_link_local() || (o[0] == 100 && o[1] & 0xc0 == 64)
}

/// Whether the two peers can be expected to talk directly, and what to do when they cannot.
fn check_direct_path(settings: &DoctorSettings<'_>) -> ProbeCheck {
    if settings.mode == NetworkMode::ForceRelay {
        return ProbeCheck {
            name: "direct_path".to_owned(),
            status: ProbeStatus::Ok,
            detail: "not used (--force-relay sends everything through the relay)".to_owned(),
        };
    }
    let v6 = local_source_addr("[2001:4860:4860::8888]:53").and_then(|ip| match ip {
        IpAddr::V6(v6) if is_global_v6(v6) => Some(v6),
        _ => None,
    });
    let v4 = local_source_addr("8.8.8.8:53").and_then(|ip| match ip {
        IpAddr::V4(v4) => Some(v4),
        IpAddr::V6(_) => None,
    });
    let port_note = settings.port.map_or_else(String::new, |p| {
        format!("; fixed UDP port {p} (forward it on the router for a direct path if the transfer shows route=relay)")
    });
    let v4_note = match v4 {
        Some(ip) if is_nat_v4(ip) => format!(
            "IPv4 is behind a NAT (local {ip}): hole punching and automatic port mapping (UPnP/NAT-PMP/PCP) are tried; if a transfer still shows route=relay the NAT does not allow it"
        ),
        Some(ip) => format!("IPv4 is public ({ip})"),
        None => "no IPv4 route".to_owned(),
    };
    let (status, lead) = match v6 {
        Some(ip) => (
            ProbeStatus::Ok,
            format!(
                "global IPv6 {ip}: a peer that also has IPv6 connects directly with no router setup; "
            ),
        ),
        None => (
            ProbeStatus::Ok,
            "no global IPv6 address: peers connect over IPv4 only; ".to_owned(),
        ),
    };
    ProbeCheck {
        name: "direct_path".to_owned(),
        status,
        detail: format!("{lead}{v4_note}{port_note}"),
    }
}

fn check_udp_gso_gro() -> ProbeCheck {
    #[cfg(target_os = "linux")]
    {
        let osrel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map_or_else(|_| "unknown".to_owned(), |s| s.trim().to_owned());
        let rmem = std::fs::read_to_string("/proc/sys/net/core/rmem_max")
            .map_or_else(|_| "unknown".to_owned(), |s| s.trim().to_owned());
        ProbeCheck {
            name: "udp_gso_gro".to_owned(),
            status: ProbeStatus::Ok,
            detail: format!("linux kernel={osrel}, rmem_max={rmem} (noq GSO/GRO + recvmmsg)"),
        }
    }
    #[cfg(target_os = "windows")]
    {
        ProbeCheck {
            name: "udp_gso_gro".to_owned(),
            status: ProbeStatus::Ok,
            detail: "windows UDP segmentation offload (noq USO/URO)".to_owned(),
        }
    }
    #[cfg(target_os = "macos")]
    {
        ProbeCheck {
            name: "udp_gso_gro".to_owned(),
            status: ProbeStatus::Ok,
            detail: "macos Apple datapath (reduced GSO compared to Linux)".to_owned(),
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        ProbeCheck {
            name: "udp_gso_gro".to_owned(),
            status: ProbeStatus::Ok,
            detail: format!("platform={}", std::env::consts::OS),
        }
    }
}

async fn check_test_peer(endpoint: &Endpoint, peer: EndpointId) -> ProbeCheck {
    let Ok(iroh_peer) = iroh::EndpointId::from_bytes(&peer) else {
        return ProbeCheck {
            name: "test_peer".to_owned(),
            status: ProbeStatus::Fail,
            detail: "invalid 32-byte test peer endpoint ID".to_owned(),
        };
    };

    if let Some(tel) = path_telemetry(endpoint, iroh_peer).await {
        let rtt = tel
            .rtt_ms
            .map_or_else(|| "unknown".to_owned(), |ms| format!("{ms}ms"));
        ProbeCheck {
            name: "test_peer".to_owned(),
            status: ProbeStatus::Ok,
            detail: format!(
                "peer={}, route={}, rtt={rtt}{}",
                iroh_peer.fmt_short(),
                tel.route,
                route_advice(&tel.route),
            ),
        }
    } else {
        ProbeCheck {
            name: "test_peer".to_owned(),
            status: ProbeStatus::Warn,
            detail: format!(
                "peer={}, route=unknown (no active or cached path info yet)",
                iroh_peer.fmt_short()
            ),
        }
    }
}

fn route_advice(route: &str) -> &'static str {
    if route.contains("relay") {
        ", relayed: slower than direct; a global IPv6 address on both sides or a forwarded UDP port (--port) makes it direct"
    } else {
        ", direct"
    }
}

const fn mode_name(mode: NetworkMode) -> &'static str {
    match mode {
        NetworkMode::LanOnly => "lan-only",
        NetworkMode::Hybrid => "hybrid",
        NetworkMode::ForceRelay => "force-relay",
    }
}

fn parse_relay_host_port(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    let (default_port, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (443u16, r)
    } else {
        let r = trimmed.strip_prefix("http://")?;
        (80u16, r)
    };

    let authority = rest.split(['/', '?', '#']).next()?.trim();
    if authority.is_empty() {
        return None;
    }

    if let Some(after_bracket) = authority.strip_prefix('[') {
        let end_bracket = after_bracket.find(']')?;
        let host = &after_bracket[..end_bracket];
        let rem = &after_bracket[end_bracket.saturating_add(1)..];
        if let Some(port_str) = rem.strip_prefix(':') {
            let port: u16 = port_str.parse().ok()?;
            Some(format!("[{host}]:{port}"))
        } else {
            Some(format!("[{host}]:{default_port}"))
        }
    } else if let Some((host, port_str)) = authority.rsplit_once(':') {
        let port: u16 = port_str.parse().ok()?;
        Some(format!("{host}:{port}"))
    } else {
        Some(format!("{authority}:{default_port}"))
    }
}
