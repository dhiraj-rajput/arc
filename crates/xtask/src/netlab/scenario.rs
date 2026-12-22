#![forbid(unsafe_code)]
//! Phase 3 network-fault and topology scenario definitions (`E02`–`E23`).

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
    /// `E04`: Randomized symmetric NAT (`nft masquerade random`) across a router namespace.
    E04SymmetricNat,
    /// `E12`: 5% packet loss, 300 ms RTT (150 ms each way), 10 Mbps bottleneck.
    E12NetemLoss,
    /// `E13`: 100% blackhole held during transfer attempt followed by recovery without restart.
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
            Self::E04SymmetricNat => {
                "Enforce randomized port-rewriting symmetric NAT across a router namespace"
            }
            Self::E12NetemLoss => "Shape link to 5% loss, 300ms RTT (150ms symmetric), 10mbit rate",
            Self::E13Blackhole => "Hold 100% packet drop blackhole during transfer, then restore",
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
