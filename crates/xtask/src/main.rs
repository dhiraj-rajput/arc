#![forbid(unsafe_code)]
//! Workspace automation binary (`cargo run -p xtask -- netlab ...`).

use std::process::{Command, ExitCode};

use anyhow::{Context, bail};
use xtask::netlab::{NetlabPlan, parse_xtask_args, run_scenarios};

struct NetnsCleanupGuard<'a> {
    teardown: &'a [Vec<String>],
}

impl Drop for NetnsCleanupGuard<'_> {
    fn drop(&mut self) {
        for argv in self.teardown {
            if let Some((bin, args)) = argv.split_first() {
                let _ = Command::new(bin).args(args).status();
            }
        }
    }
}

fn execute_plan(plan: &NetlabPlan, run_idx: usize, dry_run: bool) -> anyhow::Result<()> {
    println!(
        "[netlab] scenario={} run={run_idx} ({})",
        plan.scenario,
        plan.scenario.description()
    );

    if dry_run {
        for argv in &plan.setup_cmds {
            println!("  + {}", argv.join(" "));
        }
        for argv in &plan.teardown_cmds {
            println!("  - {}", argv.join(" "));
        }
        return Ok(());
    }

    let _cleanup = NetnsCleanupGuard {
        teardown: &plan.teardown_cmds,
    };

    for argv in &plan.setup_cmds {
        let Some((bin, args)) = argv.split_first() else {
            continue;
        };
        let status = Command::new(bin)
            .args(args)
            .status()
            .with_context(|| format!("failed spawning `{}`", argv.join(" ")))?;
        if !status.success() {
            bail!("command `{}` exited with status {status}", argv.join(" "));
        }
    }

    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "Usage: cargo run -p xtask -- netlab [--scenario <all|e02-vlan|e03-firewall-relay|e04-symmetric-nat|e12-netem-loss|e13-blackhole|e14-reorder-dup|e15-mtu1280|e21-force-relay>] [--runs <N>] [--dry-run]"
        );
        return ExitCode::SUCCESS;
    }

    let parsed = match parse_xtask_args(args) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("xtask: {err:#}");
            return ExitCode::from(2);
        }
    };

    match run_scenarios(&parsed.scenarios, parsed.runs, |plan, run_idx| {
        execute_plan(plan, run_idx, parsed.dry_run)
    }) {
        Ok(total) => {
            println!(
                "[netlab] completed {total} scenario run(s) across {} scenario(s)",
                parsed.scenarios.len()
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("xtask failed: {err:#}");
            ExitCode::FAILURE
        }
    }
}
