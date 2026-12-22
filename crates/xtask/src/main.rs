#![forbid(unsafe_code)]
//! Workspace automation binary (`cargo run -p xtask -- netlab ...`).

use std::process::ExitCode;

use xtask::netlab::{execute_plan, parse_xtask_args, run_scenarios, usage_text};

fn main() -> ExitCode {
    // nosemgrep: rust.lang.security.args.args
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", usage_text());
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
