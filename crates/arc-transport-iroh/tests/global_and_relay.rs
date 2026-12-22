#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

//! Phase 3 global networking, relay isolation, doctor probe, mDNS cache bounds,
//! route-transition telemetry, and port-scan resilience (`docs/ARC-PLAN.md` §10.3 `E02`–`E23`).

use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::time::Duration;

use arc_core::{DataPlane, ProbeStatus, Transport};
use arc_transport_iroh::{
    IrohConfig, IrohTransport, MdnsMode, NetworkMode, PathInfoSnapshot, RouteKind,
    classify_interface_addrs, path_info_from_connection,
};
use tempfile::TempDir;
use tokio::net::TcpListener;

#[tokio::test]
async fn e02_mdns_disabled_manual_ticket_and_doctor_vlan_hint() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("vlan.bin");
    fs::write(&src, b"vlan manual ticket payload").unwrap();

    let mut cfg_a = IrohConfig::lan_only(tmp.path().join("a"));
    cfg_a.mdns = MdnsMode::Off;
    cfg_a.loopback_only = true;
    let a = IrohTransport::bind(cfg_a).await.unwrap();

    let mut cfg_b = IrohConfig::lan_only(tmp.path().join("b"));
    cfg_b.mdns = MdnsMode::Off;
    cfg_b.loopback_only = true;
    let b = IrohTransport::bind(cfg_b).await.unwrap();

    let checks = Transport::doctor_probe(&a).await.unwrap();
    let mdns = checks.iter().find(|c| c.name == "mdns").unwrap();
    assert_eq!(mdns.status, ProbeStatus::Warn);
    assert!(mdns.detail.contains("arc1_"));

    b.add_peer_addr(a.endpoint_addr());
    let scanned = arc_safety::scan_sender_path(&src).unwrap();
    let prepared = a.send_file(scanned, true).await.unwrap();
    let ticket = arc_proto::Ticket {
        endpoint_id: a.endpoint_id(),
        root_hash: prepared.root_hash,
        file_name: "vlan.bin".to_owned(),
        total_bytes: prepared.total_bytes,
        expires_at_unix: u64::MAX / 2,
    };
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let got = b
        .fetch_by_ticket(ticket, out_dir.clone(), &|_| {})
        .await
        .unwrap();
    assert_eq!(got.bytes_received, prepared.total_bytes);
    assert_eq!(
        fs::read(out_dir.join("vlan.bin")).unwrap(),
        b"vlan manual ticket payload"
    );

    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
}

#[tokio::test]
async fn e03_e04_e11_e19_route_classification_interface_summary_and_upgrade_event() {
    let addrs = [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
        IpAddr::V4(Ipv4Addr::new(172, 17, 0, 2)),
        IpAddr::V4(Ipv4Addr::new(100, 100, 10, 5)),
        IpAddr::V4(Ipv4Addr::new(169, 254, 1, 9)),
        IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1)),
    ];
    let summary = classify_interface_addrs(&addrs);
    assert_eq!(summary.loopback.len(), 2);
    assert_eq!(summary.lan.len(), 1);
    assert_eq!(summary.virtual_overlay.len(), 2);
    assert_eq!(summary.link_local.len(), 1);
    assert_eq!(summary.public.len(), 2);

    assert_eq!(RouteKind::Relay.as_str(), "relay");
    assert!(!RouteKind::Relay.is_direct());
    assert!(RouteKind::DirectLan.is_direct());
    assert_eq!(RouteKind::from_label("direct · LAN"), RouteKind::DirectLan);

    // Real loopback connection reports direct LAN PathInfoSnapshot.
    let tmp = TempDir::new().unwrap();
    let mut cfg_a = IrohConfig::lan_only(tmp.path().join("a"));
    cfg_a.loopback_only = true;
    cfg_a.mdns = MdnsMode::Off;
    let a = IrohTransport::bind(cfg_a).await.unwrap();

    let mut cfg_b = IrohConfig::lan_only(tmp.path().join("b"));
    cfg_b.loopback_only = true;
    cfg_b.mdns = MdnsMode::Off;
    let b = IrohTransport::bind(cfg_b).await.unwrap();
    b.add_peer_addr(a.endpoint_addr());

    let mut rx = b.subscribe_route_changes();
    let snap: PathInfoSnapshot = b
        .probe_peer_path(a.endpoint_id(), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(snap.route, RouteKind::DirectLan);
    assert_eq!(snap.route_label, "direct · LAN");

    let ev = rx.recv().await.unwrap();
    assert_eq!(ev.peer, a.endpoint_id());
    assert_eq!(ev.to, RouteKind::DirectLan);
    assert!(!ev.upgraded);

    let conn = b
        .endpoint()
        .connect(a.endpoint().id(), arc_proto::ALPN)
        .await
        .unwrap();
    let conn_snap = path_info_from_connection(&conn).unwrap();
    assert_eq!(conn_snap.route, RouteKind::DirectLan);
    conn.close(0u32.into(), b"done");

    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
}

#[tokio::test]
async fn e05_e20_lan_only_and_unreachable_peer_fail_fast_without_relay() {
    let tmp = TempDir::new().unwrap();
    let mut cfg = IrohConfig::lan_only(tmp.path().join("lan"));
    cfg.mdns = MdnsMode::Off;
    cfg.loopback_only = true;
    cfg.connect_timeout = Duration::from_millis(300);
    let t = IrohTransport::bind(cfg).await.unwrap();
    assert!(t.is_lan_only());
    assert!(!t.is_force_relay());

    let mut cfg_decoy = IrohConfig::lan_only(tmp.path().join("decoy"));
    cfg_decoy.mdns = MdnsMode::Off;
    cfg_decoy.loopback_only = true;
    let decoy = IrohTransport::bind(cfg_decoy).await.unwrap();
    let unreachable_key = decoy.endpoint_id();
    decoy.shutdown().await.unwrap();

    let err = t
        .probe_peer_path(unreachable_key, Duration::from_millis(300))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("timed out") || err.to_string().contains("connect failed"));

    let checks = Transport::doctor_probe(&t).await.unwrap();
    let relay = checks.iter().find(|c| c.name == "relay").unwrap();
    assert_eq!(relay.status, ProbeStatus::Ok);
    assert!(relay.detail.contains("disabled"));
    let direct = checks.iter().find(|c| c.name == "direct_path").unwrap();
    assert!(direct.detail.contains("skipped"));

    t.shutdown().await.unwrap();
}

#[tokio::test]
async fn e11_e16_e19_doctor_probes_custom_relay_and_test_peer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_addr = listener.local_addr().unwrap();
    let accept_task =
        tokio::spawn(async move { while let Ok((_sock, _)) = listener.accept().await {} });
    let relay_url = format!("http://{relay_addr}");

    let tmp = TempDir::new().unwrap();
    let cfg = IrohConfig::hybrid(tmp.path().join("hyb")).with_relay_urls([relay_url.as_str()]);
    let mut cfg_peer = IrohConfig::lan_only(tmp.path().join("peer"));
    cfg_peer.loopback_only = true;
    cfg_peer.mdns = MdnsMode::Off;

    let t = IrohTransport::bind(cfg).await.unwrap();
    let peer = IrohTransport::bind(cfg_peer).await.unwrap();
    assert_eq!(t.network_mode(), NetworkMode::Hybrid);
    assert_eq!(t.relay_urls(), std::slice::from_ref(&relay_url));

    let checks = t.doctor_probe_with_peer(Some(peer.endpoint_id())).await;
    for name in [
        "endpoint",
        "interfaces",
        "outbound_udp",
        "mdns",
        "relay",
        "direct_path",
        "udp_gso_gro",
        "test_peer",
    ] {
        assert!(
            checks.iter().any(|c| c.name == name),
            "missing doctor check {name}: {checks:?}"
        );
    }
    let relay = checks.iter().find(|c| c.name == "relay").unwrap();
    assert_eq!(relay.status, ProbeStatus::Ok);
    assert!(relay.detail.contains("reachable("));
    assert!(relay.detail.contains("home="), "{}", relay.detail);
    assert!(relay.detail.contains("own_relays=1"), "{}", relay.detail);
    let direct = checks.iter().find(|c| c.name == "direct_path").unwrap();
    assert!(
        direct.detail.contains("IPv6") && direct.detail.contains("IPv4"),
        "{}",
        direct.detail
    );

    accept_task.abort();
    t.shutdown().await.unwrap();
    peer.shutdown().await.unwrap();
}

#[tokio::test]
async fn e21_force_relay_binds_zero_ip_transports_and_hides_direct_ips() {
    let tmp = TempDir::new().unwrap();
    let cfg = IrohConfig::force_relay(tmp.path().join("relay-only"))
        .with_relay_urls(["https://relay.example.invalid"]);
    let t = IrohTransport::bind(cfg).await.unwrap();

    assert_eq!(t.network_mode(), NetworkMode::ForceRelay);
    assert!(t.is_force_relay());
    assert_eq!(t.endpoint().bound_sockets(), Vec::new());
    assert_eq!(t.endpoint_addr().ip_addrs().count(), 0);

    // Direct LAN mode cannot be forced when transport is in ForceRelay.
    let src = tmp.path().join("a.txt");
    fs::write(&src, b"hi").unwrap();
    let scanned = arc_safety::scan_sender_path(&src).unwrap();
    let err = t.send_file(scanned, true).await.unwrap_err();
    assert!(err.to_string().contains("--force-relay"));

    // Doctor reports closed unreachable custom relay as Fail in ForceRelay mode.
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = dead_listener.local_addr().unwrap().port();
    drop(dead_listener);

    let cfg_dead = IrohConfig::force_relay(tmp.path().join("relay-dead"))
        .with_relay_urls([format!("http://127.0.0.1:{closed_port}")]);
    let t_dead = IrohTransport::bind(cfg_dead).await.unwrap();
    let checks = Transport::doctor_probe(&t_dead).await.unwrap();
    let relay_check = checks.iter().find(|c| c.name == "relay").unwrap();
    assert_eq!(relay_check.status, ProbeStatus::Fail);

    // Passing probe_relay = false skips TCP relay probing cleanly.
    let skipped = t_dead.doctor_probe(None, false).await;
    let skipped_relay = skipped.iter().find(|c| c.name == "relay").unwrap();
    assert!(skipped_relay.detail.contains("probe=skipped"));

    t.shutdown().await.unwrap();
    t_dead.shutdown().await.unwrap();
}

#[tokio::test]
async fn e23_random_udp_port_scan_packets_ignored_without_disruption() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("ok.bin");
    fs::write(&src, b"resilient transfer after udp junk").unwrap();

    let mut cfg_a = IrohConfig::lan_only(tmp.path().join("a"));
    cfg_a.loopback_only = true;
    cfg_a.mdns = MdnsMode::Off;
    let a = IrohTransport::bind(cfg_a).await.unwrap();

    let bound_sock = a.endpoint().bound_sockets()[0];
    let udp_probe_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    for pat in [&b"GET / HTTP/1.1\r\n\r\n"[..], &[0xFF; 64], &[0x00; 128]] {
        let _ = udp_probe_sock.send_to(pat, bound_sock);
    }

    let mut cfg_b = IrohConfig::lan_only(tmp.path().join("b"));
    cfg_b.loopback_only = true;
    cfg_b.mdns = MdnsMode::Off;
    let b = IrohTransport::bind(cfg_b).await.unwrap();
    b.add_peer_addr(a.endpoint_addr());

    let scanned = arc_safety::scan_sender_path(&src).unwrap();
    let prepared = a.send_file(scanned, true).await.unwrap();
    let ticket = arc_proto::Ticket {
        endpoint_id: a.endpoint_id(),
        root_hash: prepared.root_hash,
        file_name: "ok.bin".to_owned(),
        total_bytes: prepared.total_bytes,
        expires_at_unix: u64::MAX / 2,
    };
    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let got = b
        .fetch_by_ticket(ticket, out_dir.clone(), &|_| {})
        .await
        .unwrap();
    assert_eq!(
        fs::read(out_dir.join("ok.bin")).unwrap(),
        b"resilient transfer after udp junk"
    );
    assert_eq!(got.bytes_received, prepared.total_bytes);

    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_fixed_port_is_bound_and_reported_by_doctor() {
    let probe = UdpSocket::bind("0.0.0.0:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let tmp = TempDir::new().unwrap();
    let mut cfg = IrohConfig::hybrid(tmp.path().join("fixed")).with_port(Some(port));
    cfg.mdns = MdnsMode::Off;
    let t = IrohTransport::bind(cfg).await.unwrap();
    let ports: Vec<u16> = t
        .endpoint()
        .bound_sockets()
        .iter()
        .map(std::net::SocketAddr::port)
        .collect();
    assert!(ports.contains(&port), "bound {ports:?}, wanted {port}");

    let checks = Transport::doctor_probe(&t).await.unwrap();
    let direct = checks.iter().find(|c| c.name == "direct_path").unwrap();
    assert!(
        direct.detail.contains(&format!("fixed UDP port {port}")),
        "{}",
        direct.detail
    );
    t.shutdown().await.unwrap();
}

#[tokio::test]
async fn public_relays_are_an_opt_in_fallback_and_the_token_stays_secret() {
    let tmp = TempDir::new().unwrap();
    let own = "http://127.0.0.1:9";
    let mut only = IrohConfig::hybrid(tmp.path().join("only")).with_relay_urls([own]);
    only.mdns = MdnsMode::Off;
    let t = IrohTransport::bind(only).await.unwrap();
    assert_eq!(t.relay_urls(), [own.to_owned()]);
    t.shutdown().await.unwrap();

    let mut both = IrohConfig::hybrid(tmp.path().join("both"))
        .with_relay_urls([own])
        .with_relay_token(Some(" tok-9f8e7d ".to_owned()))
        .with_public_relay_fallback(true);
    both.mdns = MdnsMode::Off;
    assert_eq!(both.relay_token.as_deref(), Some("tok-9f8e7d"));
    let dbg = format!("{both:?}");
    assert!(
        !dbg.contains("tok-9f8e7d") && dbg.contains("[REDACTED]"),
        "IrohConfig Debug must redact relay_token: {dbg}"
    );
    let with_sk = both.clone().with_secret_key([0xAB; 32]);
    assert!(
        !format!("{with_sk:?}").contains("171"),
        "IrohConfig Debug must redact secret_key"
    );
    let t = IrohTransport::bind(both).await.unwrap();
    let checks = Transport::doctor_probe(&t).await.unwrap();
    let relay = checks.iter().find(|c| c.name == "relay").unwrap();
    assert!(
        relay.detail.contains("access_token=set"),
        "{}",
        relay.detail
    );
    assert!(
        relay.detail.contains("public_fallback=on"),
        "{}",
        relay.detail
    );
    assert!(
        !relay.detail.contains("secret"),
        "token must never be printed"
    );
    t.shutdown().await.unwrap();
}
