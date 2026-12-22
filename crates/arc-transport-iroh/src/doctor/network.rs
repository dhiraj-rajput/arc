//! Relay reachability/status and direct internet path diagnostics.

use std::collections::BTreeSet;
use std::net::{IpAddr, UdpSocket};
use std::time::{Duration, Instant};

use arc_core::{ProbeCheck, ProbeStatus};
use iroh::{Endpoint, Watcher as _};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::DoctorSettings;
use super::local::mode_name;
use crate::config::NetworkMode;

const RELAY_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const RELAY_HTTP_PEEK_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_RELAYS_TO_PROBE: usize = 4;

pub(super) async fn check_relay(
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

    let home = home_relay_summary(endpoint);
    if !settings.probe_relay {
        return ProbeCheck {
            name: "relay".to_owned(),
            status: ProbeStatus::Ok,
            detail: format!(
                "mode={}, home={home}, own_relays={}, probe=skipped",
                mode_name(mode),
                configured_relays.len(),
            ),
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
    let mut auth_rejected = false;
    for raw_url in relays.into_iter().take(MAX_RELAYS_TO_PROBE) {
        let (reachable, rejected, report) = probe_single_relay(&raw_url).await;
        if reachable {
            reachable_count = reachable_count.saturating_add(1);
        }
        if rejected {
            auth_rejected = true;
        }
        reports.push(report);
    }

    let status = if reachable_count > 0 && !auth_rejected {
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
            "mode={}, home={home}, own_relays={}{}{}, relays=[{}]",
            mode_name(mode),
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

async fn probe_single_relay(raw_url: &str) -> (bool, bool, String) {
    let Some((host_port, is_plain_http)) = parse_relay_host_port(raw_url) else {
        return (false, false, format!("{raw_url}=invalid-url"));
    };
    let started = Instant::now();
    match tokio::time::timeout(
        RELAY_PROBE_TIMEOUT,
        tokio::net::TcpStream::connect(&host_port),
    )
    .await
    {
        Ok(Ok(mut stream)) => {
            let ms = started.elapsed().as_millis();
            if is_plain_http && let Some(code) = peek_http_status(&mut stream, &host_port).await {
                if code == 401 || code == 403 {
                    return (
                        false,
                        true,
                        format!("{raw_url}=auth-rejected(http {code}, {ms}ms)"),
                    );
                }
                return (
                    true,
                    false,
                    format!("{raw_url}=reachable({ms}ms, http {code})"),
                );
            }
            (true, false, format!("{raw_url}=reachable({ms}ms)"))
        }
        Ok(Err(err)) => (false, false, format!("{raw_url}=unreachable({err})")),
        Err(_) => (
            false,
            false,
            format!("{raw_url}=timeout({}s)", RELAY_PROBE_TIMEOUT.as_secs()),
        ),
    }
}

async fn peek_http_status(stream: &mut tokio::net::TcpStream, host_port: &str) -> Option<u16> {
    let req = format!("HEAD / HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n");
    if tokio::time::timeout(RELAY_HTTP_PEEK_TIMEOUT, stream.write_all(req.as_bytes()))
        .await
        .is_err()
    {
        return None;
    }
    let mut buf = [0u8; 128];
    let n = tokio::time::timeout(RELAY_HTTP_PEEK_TIMEOUT, stream.read(&mut buf))
        .await
        .ok()?
        .ok()?;
    let head = std::str::from_utf8(buf.get(..n)?).ok()?;
    let first_line = head.lines().next()?;
    let code_str = first_line.split_whitespace().nth(1)?;
    code_str.parse::<u16>().ok()
}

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

fn is_global_v6(ip: std::net::Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    !(ip.is_unspecified()
        || ip.is_loopback()
        || first & 0xffc0 == 0xfe80
        || first & 0xfe00 == 0xfc00
        || first == 0x2001 && ip.segments()[1] == 0x0db8)
}

fn is_nat_v4(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_private() || ip.is_link_local() || (o[0] == 100 && o[1] & 0xc0 == 64)
}

pub(super) fn check_direct_path(settings: &DoctorSettings<'_>) -> ProbeCheck {
    if settings.mode == NetworkMode::ForceRelay {
        return ProbeCheck {
            name: "direct_path".to_owned(),
            status: ProbeStatus::Ok,
            detail: "not used (--force-relay sends everything through the relay)".to_owned(),
        };
    }
    if settings.mode == NetworkMode::LanOnly {
        return ProbeCheck {
            name: "direct_path".to_owned(),
            status: ProbeStatus::Ok,
            detail: "skipped (lan-only does not probe public internet routes)".to_owned(),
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
    let lead = match v6 {
        Some(ip) => format!(
            "global IPv6 {ip}: a peer that also has IPv6 connects directly with no router setup; "
        ),
        None => "no global IPv6 address: peers connect over IPv4 only; ".to_owned(),
    };
    ProbeCheck {
        name: "direct_path".to_owned(),
        status: ProbeStatus::Ok,
        detail: format!("{lead}{v4_note}{port_note}"),
    }
}

fn parse_relay_host_port(raw_url: &str) -> Option<(String, bool)> {
    let trimmed = raw_url.trim();
    let (default_port, is_plain_http, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (443u16, false, r)
    } else {
        let r = trimmed.strip_prefix("http://")?;
        (80u16, true, r)
    };

    let authority = rest.split(['/', '?', '#']).next()?.trim();
    if authority.is_empty() {
        return None;
    }

    if let Some(after_bracket) = authority.strip_prefix('[') {
        let end_bracket = after_bracket.find(']')?;
        let host = after_bracket.get(..end_bracket)?;
        let rem = after_bracket.get(end_bracket.saturating_add(1)..)?;
        if let Some(port_str) = rem.strip_prefix(':') {
            let port: u16 = port_str.parse().ok()?;
            Some((format!("[{host}]:{port}"), is_plain_http))
        } else {
            Some((format!("[{host}]:{default_port}"), is_plain_http))
        }
    } else if let Some((host, port_str)) = authority.rsplit_once(':') {
        let port: u16 = port_str.parse().ok()?;
        Some((format!("{host}:{port}"), is_plain_http))
    } else {
        Some((format!("{authority}:{default_port}"), is_plain_http))
    }
}
