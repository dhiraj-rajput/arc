#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Unit tests for `xtask netlab` command generation, 3x run policy, and cleanup (§10.2 rule 5).

use xtask::netlab::{
    DEFAULT_SCENARIO_RUNS, Scenario, build_plan, build_plan_for_id, execute_plan, parse_xtask_args,
    run_scenarios,
};

#[test]
fn all_scenarios_produce_valid_commands_and_cleanup() {
    assert_eq!(DEFAULT_SCENARIO_RUNS, 3);
    let pid = std::process::id().to_string();
    for &scenario in Scenario::ALL {
        let plan = build_plan(scenario);
        assert!(plan.setup_cmds.len() >= 11);
        // PID-unique namespace names and `lo` bring-up in every namespace.
        assert_eq!(plan.namespaces.send, format!("arc-send-{pid}"));
        assert_eq!(plan.namespaces.recv, format!("arc-recv-{pid}"));
        assert!(plan.setup_cmds.iter().any(|c| {
            c == &vec![
                "ip",
                "netns",
                "exec",
                &plan.namespaces.send,
                "ip",
                "link",
                "set",
                "lo",
                "up",
            ]
        }));
        assert!(plan.setup_cmds.iter().any(|c| {
            c == &vec![
                "ip",
                "netns",
                "exec",
                &plan.namespaces.recv,
                "ip",
                "link",
                "set",
                "lo",
                "up",
            ]
        }));

        if scenario == Scenario::E04SymmetricNat {
            let rtr = plan.namespaces.router.as_deref().unwrap();
            assert_eq!(rtr, format!("arc-rtr-{pid}"));
            assert_eq!(
                plan.teardown_cmds,
                vec![
                    vec!["ip", "netns", "del", &plan.namespaces.send],
                    vec!["ip", "netns", "del", &plan.namespaces.recv],
                    vec!["ip", "netns", "del", rtr],
                ]
            );
            assert!(
                plan.setup_cmds
                    .iter()
                    .any(|c| c.contains(&"net.ipv4.ip_forward=1".to_owned()))
            );
            assert!(
                plan.setup_cmds
                    .iter()
                    .any(|c| c.contains(&"masquerade".to_owned())
                        && c.contains(&"random".to_owned()))
            );
        } else {
            assert!(plan.namespaces.router.is_none());
            assert_eq!(
                plan.teardown_cmds,
                vec![
                    vec!["ip", "netns", "del", &plan.namespaces.send],
                    vec!["ip", "netns", "del", &plan.namespaces.recv],
                ]
            );
        }

        // Dry run must always succeed cleanly on every platform.
        execute_plan(&plan, 1, true).unwrap();
    }

    // Dry run must always succeed cleanly on every platform.
    assert_eq!(DEFAULT_SCENARIO_RUNS, 3);
}

#[test]
fn scenario_specific_rules_match_expectations() {
    let vlan = build_plan_for_id(Scenario::E02Vlan, "42");
    assert!(
        vlan.setup_cmds
            .iter()
            .any(|c| c.contains(&"5353".to_owned()))
    );

    let netem = build_plan_for_id(Scenario::E12NetemLoss, "42");
    assert!(
        netem
            .setup_cmds
            .iter()
            .any(|c| c.contains(&"5%".to_owned()) && c.contains(&"10mbit".to_owned()))
    );

    // E13Blackhole must keep the 100% drop qdisc active in setup_cmds and lift it in restore_cmds.
    let blackhole = build_plan_for_id(Scenario::E13Blackhole, "42");
    assert!(
        blackhole
            .setup_cmds
            .iter()
            .any(|c| c.contains(&"100%".to_owned()))
    );
    assert!(
        !blackhole
            .setup_cmds
            .iter()
            .any(|c| c.contains(&"del".to_owned()) && c.contains(&"qdisc".to_owned()))
    );
    assert!(
        blackhole
            .restore_cmds
            .iter()
            .any(|c| c.contains(&"del".to_owned()) && c.contains(&"qdisc".to_owned()))
    );

    let mtu = build_plan_for_id(Scenario::E15Mtu1280, "42");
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
