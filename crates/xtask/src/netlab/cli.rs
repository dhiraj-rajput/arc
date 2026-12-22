#![forbid(unsafe_code)]
//! CLI argument parsing and multi-run execution driver for `xtask netlab`.

use anyhow::{Result, bail};

use super::{DEFAULT_SCENARIO_RUNS, NetlabPlan, Scenario, build_plan};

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

/// Returns CLI usage text for `xtask netlab`.
#[must_use]
pub const fn usage_text() -> &'static str {
    "Usage: cargo run -p xtask -- netlab [--scenario <all|e02-vlan|e03-firewall-relay|e04-symmetric-nat|e12-netem-loss|e13-blackhole|e14-reorder-dup|e15-mtu1280|e21-force-relay>] [--runs <N>] [--dry-run]"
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
