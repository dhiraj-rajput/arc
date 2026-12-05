#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Unit tests for `xtask netlab` command generation, 3x run policy, and cleanup (§10.2 rule 5).

use xtask::netlab::{DEFAULT_SCENARIO_RUNS, Scenario, build_plan, parse_xtask_args, run_scenarios};

#[test]
fn all_scenarios_produce_valid_commands_and_cleanup() {
    assert_eq!(DEFAULT_SCENARIO_RUNS, 3);
    for &scenario in Scenario::ALL {
        let plan = build_plan(scenario);
        assert!(plan.setup_cmds.len() >= 10);
        assert_eq!(
            plan.teardown_cmds,
            vec![
                vec!["ip", "netns", "del", "arc-send"],
                vec!["ip", "netns", "del", "arc-recv"],
            ]
        );
    }

    let vlan = build_plan(Scenario::E02Vlan);
    assert!(
        vlan.setup_cmds
            .iter()
            .any(|c| c.contains(&"5353".to_owned()))
    );

    let netem = build_plan(Scenario::E12NetemLoss);
    assert!(
        netem
            .setup_cmds
            .iter()
            .any(|c| c.contains(&"5%".to_owned()) && c.contains(&"10mbit".to_owned()))
    );

    let mtu = build_plan(Scenario::E15Mtu1280);
    assert!(
        mtu.setup_cmds
            .iter()
            .any(|c| c.contains(&"1280".to_owned()))
    );
}

#[test]
fn one_failure_in_three_fails_scenario() {
    let mut attempts = 0usize;
    let err = run_scenarios(&[Scenario::E04SymmetricNat], 3, |_plan, run_idx| {
        attempts = attempts.saturating_add(1);
        if run_idx == 2 {
            anyhow::bail!("simulated intermittent packet loss failure");
        }
        Ok(())
    })
    .unwrap_err();
    assert!(err.to_string().contains("simulated intermittent"));
    assert_eq!(attempts, 2);

    let ok_runs = run_scenarios(&[Scenario::E02Vlan, Scenario::E21ForceRelay], 3, |_, _| {
        Ok(())
    })
    .unwrap();
    assert_eq!(ok_runs, 6);
}

#[test]
fn cli_parser_supports_defaults_and_rejects_bad_flags() {
    let args = parse_xtask_args([
        "netlab".to_owned(),
        "--scenario".to_owned(),
        "e14-reorder-dup".to_owned(),
        "--dry-run".to_owned(),
    ])
    .unwrap();
    assert_eq!(args.scenarios, vec![Scenario::E14ReorderDup]);
    assert_eq!(args.runs, 3);
    assert!(args.dry_run);

    assert!(parse_xtask_args(["unknown".to_owned()]).is_err());
    assert!(parse_xtask_args(["netlab".to_owned(), "--runs".to_owned(), "0".to_owned()]).is_err());
    assert!(
        parse_xtask_args([
            "netlab".to_owned(),
            "--scenario".to_owned(),
            "bogus".to_owned()
        ])
        .is_err()
    );
}
