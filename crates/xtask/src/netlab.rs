#![forbid(unsafe_code)]
//! Deterministic Linux `netns` + `tc netem` + `nftables` network-lab planner and runner (`E02`–`E23`).

use std::fmt;

use anyhow::{Result, bail};

/// Required repetitions per integration network scenario (§10.2 rule 5).
pub const DEFAULT_SCENARIO_RUNS: usize = 3;

/// Phase 3 network-fault and topology test scenarios (§9.2, §10.3 `E02`–`E23`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scenario {
    /// `E02`: mDNS blocked (UDP 5353 dropped) simulating isolated VLANs.
    E02Vlan,
    /// `E03`: Direct peer UDP blocked by firewall; relay fallback over HTTPS works.
    E03FirewallRelay,
    /// `E04`: Randomized symmetric NAT (`nft masquerade random`) on both endpoints.
    E04SymmetricNat,
    /// `E12`: 5% packet loss, 300 ms RTT (150 ms each way), 10 Mbps bottleneck.
    E12NetemLoss,
    /// `E13`: 100% blackhole followed by recovery without restart.
    E13Blackhole,
    /// `E14`: 25% packet reordering + 5% duplication under latency.
    E14ReorderDup,
    /// `E15`: Path MTU clamped to 1280 bytes (`ip link set mtu 1280`).
    E15Mtu1280,
    /// `E21`: `--force-relay` isolation verified to emit zero direct peer UDP packets.
    E21ForceRelay,
}

impl Scenario {
    /// All supported netlab scenarios in deterministic order.
    pub const ALL: &'static [Self] = &[
        Self::E02Vlan,
        Self::E03FirewallRelay,
        Self::E04SymmetricNat,
        Self::E12NetemLoss,
        Self::E13Blackhole,
        Self::E14ReorderDup,
        Self::E15Mtu1280,
        Self::E21ForceRelay,
    ];

    /// Parses a scenario selector (`"all"` returns [`Scenario::ALL`]).
    pub fn parse_selection(raw: &str) -> Result<Vec<Self>> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::ALL.to_vec()),
            "e02-vlan" | "e02" => Ok(vec![Self::E02Vlan]),
            "e03-firewall-relay" | "e03" => Ok(vec![Self::E03FirewallRelay]),
            "e04-symmetric-nat" | "e04" => Ok(vec![Self::E04SymmetricNat]),
            "e12-netem-loss" | "e12" => Ok(vec![Self::E12NetemLoss]),
            "e13-blackhole" | "e13" => Ok(vec![Self::E13Blackhole]),
            "e14-reorder-dup" | "e14" => Ok(vec![Self::E14ReorderDup]),
            "e15-mtu1280" | "e15" => Ok(vec![Self::E15Mtu1280]),
            "e21-force-relay" | "e21" => Ok(vec![Self::E21ForceRelay]),
            other => bail!(
                "unknown scenario `{other}` (expected all|e02-vlan|e03-firewall-relay|e04-symmetric-nat|e12-netem-loss|e13-blackhole|e14-reorder-dup|e15-mtu1280|e21-force-relay)"
            ),
        }
    }

    /// Stable identifier string for CLI flags and CI logs.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::E02Vlan => "e02-vlan",
            Self::E03FirewallRelay => "e03-firewall-relay",
            Self::E04SymmetricNat => "e04-symmetric-nat",
            Self::E12NetemLoss => "e12-netem-loss",
            Self::E13Blackhole => "e13-blackhole",
            Self::E14ReorderDup => "e14-reorder-dup",
            Self::E15Mtu1280 => "e15-mtu1280",
            Self::E21ForceRelay => "e21-force-relay",
        }
    }

    /// Human-readable description of the simulated fault.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::E02Vlan => "Drop mDNS multicast UDP 5353 across isolated VLANs",
            Self::E03FirewallRelay => {
                "Block direct peer UDP traffic while permitting TCP/443 relay"
            }
            Self::E04SymmetricNat => "Enforce randomized port-rewriting symmetric NAT via nftables",
            Self::E12NetemLoss => "Shape link to 5% loss, 300ms RTT (150ms symmetric), 10mbit rate",
            Self::E13Blackhole => "Inject temporary 100% packet drop blackhole and restore",
            Self::E14ReorderDup => "Inject 25% packet reordering and 5% duplication via netem",
            Self::E15Mtu1280 => "Clamp veth MTU to 1280 bytes to test QUIC PMTUD",
            Self::E21ForceRelay => "Verify zero direct UDP packets under arcd --force-relay",
        }
    }
}

impl fmt::Display for Scenario {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.slug())
    }
}

/// Exact setup and teardown command argv lists for one `netns`/`tc`/`nft` scenario run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetlabPlan {
    /// Target scenario.
    pub scenario: Scenario,
    /// Ordered shell-free argv invocations to stand up the fault environment.
    pub setup_cmds: Vec<Vec<String>>,
    /// Ordered cleanup argv invocations always run after pass or fail.
    pub teardown_cmds: Vec<Vec<String>>,
}

/// Builds a deterministic, shell-injection-free [`NetlabPlan`] for `scenario`.
#[must_use]
pub fn build_plan(scenario: Scenario) -> NetlabPlan {
    let mut setup_cmds = base_netns_cmds();
    append_scenario_cmds(scenario, &mut setup_cmds);
    let teardown_cmds = vec![
        cmd(&["ip", "netns", "del", "arc-send"]),
        cmd(&["ip", "netns", "del", "arc-recv"]),
    ];
    NetlabPlan {
        scenario,
        setup_cmds,
        teardown_cmds,
    }
}

fn base_netns_cmds() -> Vec<Vec<String>> {
    let raw: &[&[&str]] = &[
        &["ip", "netns", "add", "arc-send"],
        &["ip", "netns", "add", "arc-recv"],
        &[
            "ip",
            "link",
            "add",
            "veth-send",
            "type",
            "veth",
            "peer",
            "name",
            "veth-recv",
        ],
        &["ip", "link", "set", "veth-send", "netns", "arc-send"],
        &["ip", "link", "set", "veth-recv", "netns", "arc-recv"],
        &[
            "ip",
            "netns",
            "exec",
            "arc-send",
            "ip",
            "addr",
            "add",
            "10.99.0.1/24",
            "dev",
            "veth-send",
        ],
        &[
            "ip",
            "netns",
            "exec",
            "arc-recv",
            "ip",
            "addr",
            "add",
            "10.99.0.2/24",
            "dev",
            "veth-recv",
        ],
        &[
            "ip",
            "netns",
            "exec",
            "arc-send",
            "ip",
            "link",
            "set",
            "veth-send",
            "up",
        ],
        &[
            "ip",
            "netns",
            "exec",
            "arc-recv",
            "ip",
            "link",
            "set",
            "veth-recv",
            "up",
        ],
    ];
    raw.iter().map(|parts| cmd(parts)).collect()
}

fn append_nft_filter(
    cmds: &mut Vec<Vec<String>>,
    family: &str,
    table: &str,
    chain: &str,
    chain_def: &[&str],
    rule: &[&str],
) {
    cmds.push(cmd(&[
        "ip", "netns", "exec", "arc-send", "nft", "add", "table", family, table,
    ]));
    let mut chain_cmd = vec![
        "ip", "netns", "exec", "arc-send", "nft", "add", "chain", family, table, chain,
    ];
    chain_cmd.extend_from_slice(chain_def);
    cmds.push(cmd(&chain_cmd));
    let mut rule_cmd = vec![
        "ip", "netns", "exec", "arc-send", "nft", "add", "rule", family, table, chain,
    ];
    rule_cmd.extend_from_slice(rule);
    cmds.push(cmd(&rule_cmd));
}

fn cmd_words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

fn append_scenario_cmds(scenario: Scenario, setup_cmds: &mut Vec<Vec<String>>) {
    match scenario {
        Scenario::E02Vlan => append_nft_filter(
            setup_cmds,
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
            "inet",
            "arcfw",
            "forward",
            &[
                "{", "type", "filter", "hook", "output", "priority", "0", ";", "}",
            ],
            &["ip", "daddr", "10.99.0.2", "udp", "drop"],
        ),
        Scenario::E04SymmetricNat => append_nft_filter(
            setup_cmds,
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
            &["oifname", "veth-send", "masquerade", "random"],
        ),
        Scenario::E21ForceRelay => append_nft_filter(
            setup_cmds,
            "inet",
            "arcisolated",
            "output",
            &[
                "{", "type", "filter", "hook", "output", "priority", "0", ";", "}",
            ],
            &["ip", "daddr", "10.99.0.2", "counter", "drop"],
        ),
        Scenario::E12NetemLoss
        | Scenario::E13Blackhole
        | Scenario::E14ReorderDup
        | Scenario::E15Mtu1280 => append_netem_scenario_cmds(scenario, setup_cmds),
    }
}

fn append_netem_scenario_cmds(scenario: Scenario, setup_cmds: &mut Vec<Vec<String>>) {
    match scenario {
        Scenario::E12NetemLoss => {
            setup_cmds.push(cmd_words(
                "ip netns exec arc-send tc qdisc replace dev veth-send root netem delay 150ms loss 5% rate 10mbit",
            ));
            setup_cmds.push(cmd_words(
                "ip netns exec arc-recv tc qdisc replace dev veth-recv root netem delay 150ms loss 5% rate 10mbit",
            ));
        }
        Scenario::E13Blackhole => {
            setup_cmds.push(cmd_words(
                "ip netns exec arc-send tc qdisc replace dev veth-send root netem loss 100%",
            ));
            setup_cmds.push(cmd_words(
                "ip netns exec arc-send tc qdisc del dev veth-send root",
            ));
        }
        Scenario::E14ReorderDup => {
            setup_cmds.push(cmd_words(
                "ip netns exec arc-send tc qdisc replace dev veth-send root netem delay 20ms reorder 25% 50% duplicate 5%",
            ));
        }
        Scenario::E15Mtu1280 => {
            setup_cmds.push(cmd_words(
                "ip netns exec arc-send ip link set dev veth-send mtu 1280",
            ));
            setup_cmds.push(cmd_words(
                "ip netns exec arc-recv ip link set dev veth-recv mtu 1280",
            ));
        }
        Scenario::E02Vlan
        | Scenario::E03FirewallRelay
        | Scenario::E04SymmetricNat
        | Scenario::E21ForceRelay => {}
    }
}

/// Runs each scenario `runs` times; any single failure in the batch fails the suite (§10.2 rule 5).
pub fn run_scenarios<F>(scenarios: &[Scenario], runs: usize, mut runner: F) -> Result<usize>
where
    F: FnMut(&NetlabPlan, usize) -> Result<()>,
{
    if runs == 0 {
        bail!("--runs must be at least 1");
    }
    let mut executed = 0usize;
    for &scenario in scenarios {
        let plan = build_plan(scenario);
        for run_idx in 1..=runs {
            runner(&plan, run_idx)?;
            executed = executed.saturating_add(1);
        }
    }
    Ok(executed)
}

/// Parsed CLI options for `cargo run -p xtask -- netlab`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetlabArgs {
    /// Scenarios to execute.
    pub scenarios: Vec<Scenario>,
    /// Repetitions per scenario (default `3`, §10.2 rule 5).
    pub runs: usize,
    /// When `true`, prints commands without invoking `ip`/`tc`/`nft`.
    pub dry_run: bool,
}

/// Parses `xtask` CLI arguments.
pub fn parse_xtask_args<I>(args: I) -> Result<NetlabArgs>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let Some(subcmd) = iter.next() else {
        bail!("missing subcommand (expected `netlab`)");
    };
    if subcmd != "netlab" {
        bail!("unknown xtask subcommand `{subcmd}` (expected `netlab`)");
    }

    let mut scenarios = Scenario::ALL.to_vec();
    let mut runs = DEFAULT_SCENARIO_RUNS;
    let mut dry_run = false;

    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--scenario" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("missing value for --scenario"))?;
                scenarios = Scenario::parse_selection(&raw)?;
            }
            "--runs" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("missing value for --runs"))?;
                runs = raw.parse::<usize>()?;
                if runs == 0 {
                    bail!("--runs must be >= 1");
                }
            }
            "--dry-run" => dry_run = true,
            other => bail!("unknown xtask netlab flag `{other}`"),
        }
    }

    Ok(NetlabArgs {
        scenarios,
        runs,
        dry_run,
    })
}

fn cmd(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}
