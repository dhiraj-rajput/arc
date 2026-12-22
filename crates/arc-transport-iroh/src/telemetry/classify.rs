//! IP, interface, and route classification (`E11`, `E19`), including IPv4-mapped IPv6 handling.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use iroh::TransportAddr;

/// Normalized peer route category reported across telemetry and UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RouteKind {
    /// Direct UDP/QUIC path over a local/private LAN or loopback address.
    DirectLan,
    /// Direct UDP/QUIC path over a public internet address.
    DirectInternet,
    /// Traffic currently relayed through an iroh relay server.
    Relay,
}

impl RouteKind {
    /// Stable display label (`"direct · LAN"`, `"direct · internet"`, or `"relay"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DirectLan => "direct · LAN",
            Self::DirectInternet => "direct · internet",
            Self::Relay => "relay",
        }
    }

    /// Returns `true` for direct P2P paths (`DirectLan` or `DirectInternet`).
    #[must_use]
    pub const fn is_direct(self) -> bool {
        matches!(self, Self::DirectLan | Self::DirectInternet)
    }

    /// Parses a display route label back into [`RouteKind`].
    #[must_use]
    pub fn from_label(label: &str) -> Self {
        match label {
            "direct · LAN" => Self::DirectLan,
            "relay" => Self::Relay,
            _ => Self::DirectInternet,
        }
    }
}

/// Factual interface address classification (`E11`, `E19`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InterfaceSummary {
    /// Loopback IPv4/IPv6 addresses (`127.0.0.0/8`, `::1`).
    pub loopback: Vec<IpAddr>,
    /// Private LAN addresses (`10.0.0.0/8`, `192.168.0.0/16`, `172.16-31/12` excluding Docker default, ULA `fc00::/7`).
    pub lan: Vec<IpAddr>,
    /// Link-local addresses (`169.254.0.0/16`, `fe80::/10`).
    pub link_local: Vec<IpAddr>,
    /// Common virtual bridge / overlay VPN ranges (`172.17.0.0/16` Docker, `100.64.0.0/10` CGNAT/Tailscale).
    pub virtual_overlay: Vec<IpAddr>,
    /// Publicly routable unicast IPv4/IPv6 addresses.
    pub public: Vec<IpAddr>,
}

/// Classifies local or observed IP addresses into observational categories (`E11`, `E19`).
#[must_use]
pub fn classify_interface_addrs(addrs: &[IpAddr]) -> InterfaceSummary {
    let mut summary = InterfaceSummary::default();
    for &ip in addrs {
        match ip {
            IpAddr::V4(v4) => classify_v4(v4, ip, &mut summary),
            IpAddr::V6(v6) => classify_v6(v6, ip, &mut summary),
        }
    }
    summary
}

fn classify_v4(v4: Ipv4Addr, ip: IpAddr, summary: &mut InterfaceSummary) {
    let octets = v4.octets();
    if v4.is_loopback() {
        summary.loopback.push(ip);
    } else if v4.is_link_local() {
        summary.link_local.push(ip);
    } else if (octets[0] == 172 && octets[1] == 17)
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
    {
        summary.virtual_overlay.push(ip);
    } else if v4.is_private() {
        summary.lan.push(ip);
    } else if !v4.is_unspecified() && !v4.is_multicast() {
        summary.public.push(ip);
    }
}

fn classify_v6(v6: Ipv6Addr, ip: IpAddr, summary: &mut InterfaceSummary) {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        classify_v4(mapped, ip, summary);
        return;
    }
    if v6.is_loopback() {
        summary.loopback.push(ip);
    } else if v6.is_unicast_link_local() {
        summary.link_local.push(ip);
    } else if v6.is_unique_local() {
        summary.lan.push(ip);
    } else if !v6.is_unspecified() && !v6.is_multicast() {
        summary.public.push(ip);
    }
}

pub(crate) const fn classify_route_kind(addr: &TransportAddr) -> RouteKind {
    match addr {
        TransportAddr::Ip(sock) => {
            if is_lan_ip(sock.ip()) {
                RouteKind::DirectLan
            } else {
                RouteKind::DirectInternet
            }
        }
        TransportAddr::Relay(_) => RouteKind::Relay,
        _ => RouteKind::DirectInternet,
    }
}

pub(crate) const fn classify_ip(ip: IpAddr) -> &'static str {
    if is_lan_ip(ip) {
        "direct · LAN"
    } else {
        "direct · internet"
    }
}

const fn is_lan_v4(v4: Ipv4Addr) -> bool {
    v4.is_loopback() || v4.is_private() || v4.is_link_local()
}

pub(crate) const fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_lan_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_lan_v4(mapped);
            }
            v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
        }
    }
}
