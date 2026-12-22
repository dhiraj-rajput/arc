#![forbid(unsafe_code)]
//! Deterministic Linux `netns` + `tc netem` + `nftables` network-lab planner and harness (`E02`–`E23`).

mod cli;
mod harness;
mod plan;
mod scenario;

pub use cli::{NetlabArgs, parse_xtask_args, run_scenarios, usage_text};
pub use harness::execute_plan;
pub use plan::{NetlabNamespaces, NetlabPlan, build_plan, build_plan_for_id};
pub use scenario::{DEFAULT_SCENARIO_RUNS, Scenario};
