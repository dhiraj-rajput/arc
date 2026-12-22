#![forbid(unsafe_code)]
//! Shell-free `ip netns` / `tc netem` / `nftables` topology and fault plan builder.

use super::Scenario;

/// Unique Linux network namespace names created for one scenario run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetlabNamespaces {
    /// Sender namespace.
    pub send: String,
    /// Receiver namespace.
    pub recv: String,
    /// Optional intermediate NAT router namespace (`E04SymmetricNat`).
    pub router: Option<String>,
}

/// Exact setup, mid-run restore, and teardown command argv lists for one scenario run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetlabPlan {
    /// Target scenario.
    pub scenario: Scenario,
    /// Namespace names used by this plan.
    pub namespaces: NetlabNamespaces,
    /// IPv4 address assigned to the sender namespace.
    pub send_ip: String,
    /// IPv4 address assigned to the receiver namespace.
    pub recv_ip: String,
    /// Ordered shell-free argv invocations to stand up the fault environment.
    pub setup_cmds: Vec<Vec<String>>,
    /// Ordered recovery argv invocations run mid-transfer (e.g. `E13Blackhole` lift).
    pub restore_cmds: Vec<Vec<String>>,
    /// Ordered cleanup argv invocations always run after pass or fail.
    pub teardown_cmds: Vec<Vec<String>>,
}

/// Builds a deterministic, PID-unique, shell-injection-free [`NetlabPlan`] for `scenario`.
#[must_use]
pub fn build_plan(scenario: Scenario) -> NetlabPlan {
    let pid = std::process::id();
    build_plan_for_id(scenario, &pid.to_string())
}

/// Builds a [`NetlabPlan`] scoped to `unique_id` (useful for deterministic tests).
#[must_use]
pub fn build_plan_for_id(scenario: Scenario, unique_id: &str) -> NetlabPlan {
    let short = short_if_suffix(unique_id);
    if scenario == Scenario::E04SymmetricNat {
        return build_symmetric_nat_plan(unique_id, &short);
    }

    let ns_send = format!("arc-send-{unique_id}");
    let ns_recv = format!("arc-recv-{unique_id}");
    let veth_send = format!("as-{short}");
    let veth_recv = format!("ar-{short}");

    let mut setup_cmds = base_two_ns_cmds(&ns_send, &ns_recv, &veth_send, &veth_recv);
    let mut restore_cmds = Vec::new();
    append_two_ns_scenario_cmds(
        scenario,
        &ns_send,
        &ns_recv,
        &veth_send,
        &veth_recv,
        &mut setup_cmds,
        &mut restore_cmds,
    );

    let teardown_cmds = vec![
        cmd(&["ip", "netns", "del", &ns_send]),
        cmd(&["ip", "netns", "del", &ns_recv]),
    ];

    NetlabPlan {
        scenario,
        namespaces: NetlabNamespaces {
            send: ns_send,
            recv: ns_recv,
            router: None,
        },
        send_ip: "10.99.0.1".to_owned(),
        recv_ip: "10.99.0.2".to_owned(),
        setup_cmds,
        restore_cmds,
        teardown_cmds,
    }
}

fn ns_exec(ns: &str, args: &[&str]) -> Vec<String> {
    let mut out = vec![
        "ip".to_owned(),
        "netns".to_owned(),
        "exec".to_owned(),
        ns.to_owned(),
    ];
    out.extend(args.iter().map(|s| (*s).to_owned()));
    out
}

fn symmetric_nat_link_cmds(
    ns_send: &str,
    ns_rtr: &str,
    ns_recv: &str,
    v_send: &str,
    v_rtr_left: &str,
    v_rtr_right: &str,
    v_recv: &str,
) -> Vec<Vec<String>> {
    vec![
        cmd(&["ip", "netns", "add", ns_send]),
        cmd(&["ip", "netns", "add", ns_rtr]),
        cmd(&["ip", "netns", "add", ns_recv]),
        ns_exec(ns_send, &["ip", "link", "set", "lo", "up"]),
        ns_exec(ns_rtr, &["ip", "link", "set", "lo", "up"]),
        ns_exec(ns_recv, &["ip", "link", "set", "lo", "up"]),
        cmd(&[
            "ip", "link", "add", v_send, "type", "veth", "peer", "name", v_rtr_left,
        ]),
        cmd(&[
            "ip",
            "link",
            "add",
            v_recv,
            "type",
            "veth",
            "peer",
            "name",
            v_rtr_right,
        ]),
        cmd(&["ip", "link", "set", v_send, "netns", ns_send]),
        cmd(&["ip", "link", "set", v_rtr_left, "netns", ns_rtr]),
        cmd(&["ip", "link", "set", v_rtr_right, "netns", ns_rtr]),
        cmd(&["ip", "link", "set", v_recv, "netns", ns_recv]),
    ]
}

fn symmetric_nat_route_cmds(
    ns_send: &str,
    ns_rtr: &str,
    ns_recv: &str,
    v_send: &str,
    v_rtr_left: &str,
    v_rtr_right: &str,
    v_recv: &str,
) -> Vec<Vec<String>> {
    vec![
        ns_exec(
            ns_send,
            &["ip", "addr", "add", "10.99.1.2/24", "dev", v_send],
        ),
        ns_exec(
            ns_rtr,
            &["ip", "addr", "add", "10.99.1.1/24", "dev", v_rtr_left],
        ),
        ns_exec(
            ns_rtr,
            &["ip", "addr", "add", "10.99.2.1/24", "dev", v_rtr_right],
        ),
        ns_exec(
            ns_recv,
            &["ip", "addr", "add", "10.99.2.2/24", "dev", v_recv],
        ),
        ns_exec(ns_send, &["ip", "link", "set", v_send, "up"]),
        ns_exec(ns_rtr, &["ip", "link", "set", v_rtr_left, "up"]),
        ns_exec(ns_rtr, &["ip", "link", "set", v_rtr_right, "up"]),
        ns_exec(ns_recv, &["ip", "link", "set", v_recv, "up"]),
        ns_exec(ns_rtr, &["sysctl", "-w", "net.ipv4.ip_forward=1"]),
        ns_exec(
            ns_send,
            &["ip", "route", "add", "default", "via", "10.99.1.1"],
        ),
        ns_exec(
            ns_recv,
            &["ip", "route", "add", "default", "via", "10.99.2.1"],
        ),
    ]
}

/// Builds a 3-namespace (`send <-> router <-> recv`) topology performing real symmetric NAT
/// (`nft masquerade random`) on the intermediate router namespace.
fn build_symmetric_nat_plan(unique_id: &str, short: &str) -> NetlabPlan {
    let ns_send = format!("arc-send-{unique_id}");
    let ns_rtr = format!("arc-rtr-{unique_id}");
    let ns_recv = format!("arc-recv-{unique_id}");
    let v_send = format!("as-{short}");
    let v_rtr_left = format!("rs-{short}");
    let v_rtr_right = format!("rr-{short}");
    let v_recv = format!("ar-{short}");

    let mut setup_cmds = symmetric_nat_link_cmds(
        &ns_send,
        &ns_rtr,
        &ns_recv,
        &v_send,
        &v_rtr_left,
        &v_rtr_right,
        &v_recv,
    );
    setup_cmds.extend(symmetric_nat_route_cmds(
        &ns_send,
        &ns_rtr,
        &ns_recv,
        &v_send,
        &v_rtr_left,
        &v_rtr_right,
        &v_recv,
    ));

    append_nft_filter(
        &mut setup_cmds,
        &ns_rtr,
        "ip",
        "arcnat",
        "postrouting",
        &[
            "{",
            "type",
            "nat",
            "hook",
            "postrouting",
            "priority",
            "100",
            ";",
            "}",
        ],
        &["oifname", &v_rtr_right, "masquerade", "random"],
    );
    setup_cmds.push(cmd(&[
        "ip",
        "netns",
        "exec",
        &ns_rtr,
        "nft",
        "add",
        "rule",
        "ip",
        "arcnat",
        "postrouting",
        "oifname",
        &v_rtr_left,
        "masquerade",
        "random",
    ]));

    let teardown_cmds = vec![
        cmd(&["ip", "netns", "del", &ns_send]),
        cmd(&["ip", "netns", "del", &ns_recv]),
        cmd(&["ip", "netns", "del", &ns_rtr]),
    ];

    NetlabPlan {
        scenario: Scenario::E04SymmetricNat,
        namespaces: NetlabNamespaces {
            send: ns_send,
            recv: ns_recv,
            router: Some(ns_rtr),
        },
        send_ip: "10.99.1.2".to_owned(),
        recv_ip: "10.99.2.2".to_owned(),
        setup_cmds,
        restore_cmds: Vec::new(),
        teardown_cmds,
    }
}

fn base_two_ns_cmds(
    ns_send: &str,
    ns_recv: &str,
    veth_send: &str,
    veth_recv: &str,
) -> Vec<Vec<String>> {
    vec![
        cmd(&["ip", "netns", "add", ns_send]),
        cmd(&["ip", "netns", "add", ns_recv]),
        cmd(&[
            "ip", "netns", "exec", ns_send, "ip", "link", "set", "lo", "up",
        ]),
        cmd(&[
            "ip", "netns", "exec", ns_recv, "ip", "link", "set", "lo", "up",
        ]),
        cmd(&[
            "ip", "link", "add", veth_send, "type", "veth", "peer", "name", veth_recv,
        ]),
        cmd(&["ip", "link", "set", veth_send, "netns", ns_send]),
        cmd(&["ip", "link", "set", veth_recv, "netns", ns_recv]),
        cmd(&[
            "ip",
            "netns",
            "exec",
            ns_send,
            "ip",
            "addr",
            "add",
            "10.99.0.1/24",
            "dev",
            veth_send,
        ]),
        cmd(&[
            "ip",
            "netns",
            "exec",
            ns_recv,
            "ip",
            "addr",
            "add",
            "10.99.0.2/24",
            "dev",
            veth_recv,
        ]),
        cmd(&[
            "ip", "netns", "exec", ns_send, "ip", "link", "set", veth_send, "up",
        ]),
        cmd(&[
            "ip", "netns", "exec", ns_recv, "ip", "link", "set", veth_recv, "up",
        ]),
        ns_exec(
            ns_send,
            &["ip", "route", "add", "224.0.0.0/4", "dev", veth_send],
        ),
        ns_exec(
            ns_recv,
            &["ip", "route", "add", "224.0.0.0/4", "dev", veth_recv],
        ),
    ]
}

fn append_nft_filter(
    cmds: &mut Vec<Vec<String>>,
    ns: &str,
    family: &str,
    table: &str,
    chain: &str,
    chain_def: &[&str],
    rule: &[&str],
) {
    cmds.push(cmd(&[
        "ip", "netns", "exec", ns, "nft", "add", "table", family, table,
    ]));
    let mut chain_cmd = vec![
        "ip", "netns", "exec", ns, "nft", "add", "chain", family, table, chain,
    ];
    chain_cmd.extend_from_slice(chain_def);
    cmds.push(cmd(&chain_cmd));
    let mut rule_cmd = vec![
        "ip", "netns", "exec", ns, "nft", "add", "rule", family, table, chain,
    ];
    rule_cmd.extend_from_slice(rule);
    cmds.push(cmd(&rule_cmd));
}

fn append_two_ns_scenario_cmds(
    scenario: Scenario,
    ns_send: &str,
    ns_recv: &str,
    veth_send: &str,
    veth_recv: &str,
    setup_cmds: &mut Vec<Vec<String>>,
    restore_cmds: &mut Vec<Vec<String>>,
) {
    match scenario {
        Scenario::E02Vlan => append_nft_filter(
            setup_cmds,
            ns_send,
            "inet",
            "arcfilter",
            "output",
            &[
                "{", "type", "filter", "hook", "output", "priority", "0", ";", "}",
            ],
            &["udp", "dport", "5353", "drop"],
        ),
        Scenario::E03FirewallRelay => append_nft_filter(
            setup_cmds,
            ns_send,
            "inet",
            "arcfw",
            "output",
            &[
                "{", "type", "filter", "hook", "output", "priority", "0", ";", "}",
            ],
            &["ip", "daddr", "10.99.0.2", "ip", "protocol", "udp", "drop"],
        ),
        Scenario::E21ForceRelay => append_nft_filter(
            setup_cmds,
            ns_send,
            "inet",
            "arcisolated",
            "output",
            &[
                "{", "type", "filter", "hook", "output", "priority", "0", ";", "}",
            ],
            &["ip", "daddr", "10.99.0.2", "counter", "drop"],
        ),
        Scenario::E12NetemLoss => {
            setup_cmds.push(cmd(&[
                "ip", "netns", "exec", ns_send, "tc", "qdisc", "replace", "dev", veth_send, "root",
                "netem", "delay", "150ms", "loss", "5%", "rate", "10mbit",
            ]));
            setup_cmds.push(cmd(&[
                "ip", "netns", "exec", ns_recv, "tc", "qdisc", "replace", "dev", veth_recv, "root",
                "netem", "delay", "150ms", "loss", "5%", "rate", "10mbit",
            ]));
        }
        Scenario::E13Blackhole => {
            // Keep blackhole active during transfer check; harness executes `restore_cmds` mid-run.
            setup_cmds.push(cmd(&[
                "ip", "netns", "exec", ns_send, "tc", "qdisc", "replace", "dev", veth_send, "root",
                "netem", "loss", "100%",
            ]));
            restore_cmds.push(cmd(&[
                "ip", "netns", "exec", ns_send, "tc", "qdisc", "del", "dev", veth_send, "root",
            ]));
        }
        Scenario::E14ReorderDup => {
            setup_cmds.push(cmd(&[
                "ip",
                "netns",
                "exec",
                ns_send,
                "tc",
                "qdisc",
                "replace",
                "dev",
                veth_send,
                "root",
                "netem",
                "delay",
                "20ms",
                "reorder",
                "25%",
                "50%",
                "duplicate",
                "5%",
            ]));
        }
        Scenario::E15Mtu1280 => {
            setup_cmds.push(cmd(&[
                "ip", "netns", "exec", ns_send, "ip", "link", "set", "dev", veth_send, "mtu",
                "1280",
            ]));
            setup_cmds.push(cmd(&[
                "ip", "netns", "exec", ns_recv, "ip", "link", "set", "dev", veth_recv, "mtu",
                "1280",
            ]));
        }
        Scenario::E04SymmetricNat => {}
    }
}

/// Truncates `unique_id` to <= 8 ASCII alphanumeric chars so `xx-<suffix>` always fits Linux's
/// 15-byte `IFNAMSIZ` interface name limit.
fn short_if_suffix(unique_id: &str) -> String {
    let clean: String = unique_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    if clean.len() <= 8 {
        clean
    } else {
        clean[clean.len().saturating_sub(8)..].to_owned()
    }
}

fn cmd(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}
