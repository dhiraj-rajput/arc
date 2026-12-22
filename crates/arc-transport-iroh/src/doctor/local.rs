//! Local interface, UDP socket, mDNS, and kernel datapath diagnostic checks.

use std::net::{IpAddr, UdpSocket};

use arc_core::{ProbeCheck, ProbeStatus};
use iroh::Endpoint;

use super::MdnsState;
use crate::config::NetworkMode;
use crate::telemetry::classify_interface_addrs;

pub(super) const fn mode_name(mode: NetworkMode) -> &'static str {
    match mode {
        NetworkMode::LanOnly => "lan-only",
        NetworkMode::Hybrid => "hybrid",
        NetworkMode::ForceRelay => "force-relay",
    }
}

pub(super) fn check_endpoint(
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

pub(super) fn check_interfaces(
    addr: &iroh::EndpointAddr,
    bound: &[std::net::SocketAddr],
    mode: NetworkMode,
) -> ProbeCheck {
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

    let status = if mode == NetworkMode::ForceRelay
        || !ipv4_addrs.is_empty()
        || !ipv6_addrs.is_empty()
        || !bound.is_empty()
    {
        ProbeStatus::Ok
    } else {
        ProbeStatus::Warn
    };

    ProbeCheck {
        name: "interfaces".to_owned(),
        status,
        detail: format!(
            "observed_v4=[{}], observed_v6=[{}], classes=(lan:{}, public:{}, virtual:{}, loopback:{})",
            ipv4_addrs.join(", "),
            ipv6_addrs.join(", "),
            summary.lan.len(),
            summary.public.len(),
            summary.virtual_overlay.len(),
            summary.loopback.len()
        ),
    }
}

pub(super) fn check_outbound_udp(mode: NetworkMode) -> ProbeCheck {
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

pub(super) fn check_mdns(mdns_state: &MdnsState, mode: NetworkMode) -> ProbeCheck {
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

pub(super) fn check_udp_gso_gro() -> ProbeCheck {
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
