#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Candidate, Check, Cx, Findings, Outcome, Said, Verdict, Workspace};
use os::Observed;
use support::{
    GREETING, Harness, SessionPlan, captured, check, exited, fix_and_hand_back, greeting_checks,
    run_check, starts_of,
};

fn with_candidate<T>(
    harness: &Harness,
    work: impl FnOnce(&mut Cx<'_>, &Workspace, &Candidate) -> T,
) -> T {
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.os.on_stop(|_| Some(Observed::Absent));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix it")).unwrap()
    else {
        panic!("not done");
    };
    work(&mut cx, &workspace, &candidate)
}

#[test]
fn checks_run_in_order_and_a_pass_lists_every_check_that_passed() {
    let harness = Harness::new();
    harness.check_ends("lint", vec![exited(0)]);
    let verdict = with_candidate(&harness, |cx, workspace, candidate| {
        let mut checks = greeting_checks();
        checks.push(check("lint", "lint"));
        cx.check(workspace, candidate, &checks).unwrap()
    });
    let Verdict::Pass(checked) = verdict else {
        panic!("{verdict:?}");
    };
    assert_eq!(checked.checks(), ["greeting", "lint"]);
    let starts: Vec<String> = harness
        .os
        .starts()
        .into_iter()
        .map(|spec| spec.command[0].clone())
        .collect();
    assert_eq!(starts, ["claude", "check-greeting", "lint"]);
}

#[test]
fn a_check_that_cannot_run_is_no_verdict_and_the_rest_are_skipped() {
    let harness = Harness::new();
    harness.check_ends("missing-tool", vec![exited(127)]);
    let verdict = with_candidate(&harness, |cx, workspace, candidate| {
        let checks = [
            check("tool", "missing-tool"),
            check("greeting", "check-greeting"),
        ];
        cx.check(workspace, candidate, &checks).unwrap()
    });
    assert_eq!(
        verdict,
        Verdict::NoVerdict {
            check: String::from("tool"),
            why: String::from("could not run: exit 127")
        }
    );
    assert!(starts_of(&harness, "check-greeting").is_empty());
}

#[test]
fn a_check_past_its_limit_is_stopped_and_fails() {
    let harness = Harness::new();
    harness.check_ends(
        "slow",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let verdict = with_candidate(&harness, |cx, workspace, candidate| {
        let mut slow = run_check("slow", "slow");
        slow.time_limit = SignedDuration::from_mins(2);
        cx.check(workspace, candidate, &[Check::Run(slow)]).unwrap()
    });
    let Verdict::Fail(findings) = verdict else {
        panic!("{verdict:?}");
    };
    assert_eq!(
        (
            findings.check.as_str(),
            findings.exit,
            findings.why.as_str()
        ),
        ("slow", None, "ran past its limit of 2m")
    );
    assert_eq!(
        harness.os.stops(),
        vec![starts_of(&harness, "slow")[0].name.clone()]
    );
}

#[test]
fn a_failure_carries_the_last_4000_bytes_of_its_output() {
    let harness = Harness::new();
    let verdict = with_candidate(&harness, |cx, workspace, candidate| {
        cx.check(workspace, candidate, &[check("noisy", "noisy")])
            .unwrap()
    });
    let Verdict::Fail(Findings {
        exit, output_tail, ..
    }) = verdict
    else {
        panic!("{verdict:?}");
    };
    assert_eq!(exit, Some(1));
    assert_eq!(output_tail.len(), 4000);
    assert!(output_tail.ends_with("aaaTHE END\n"));
}

#[test]
fn a_dirty_or_moved_work_tree_is_no_verdict_and_runs_nothing() {
    let harness = Harness::new();
    let (dirty, moved) = with_candidate(&harness, |cx, workspace, candidate| {
        std::fs::write(workspace.path.join("stray.txt"), "left behind").unwrap();
        let dirty = cx.check(workspace, candidate, &greeting_checks()).unwrap();
        support::git(&workspace.path, &["add", "-A"]);
        support::git(&workspace.path, &["commit", "-q", "-m", "moved on"]);
        let moved = cx.check(workspace, candidate, &greeting_checks()).unwrap();
        (dirty, moved)
    });
    for verdict in [dirty, moved] {
        assert_eq!(
            verdict,
            Verdict::NoVerdict {
                check: String::from("greeting"),
                why: String::from("the workspace is not at the candidate")
            }
        );
    }
    assert!(starts_of(&harness, "check-greeting").is_empty());
}

#[test]
fn the_same_check_on_the_same_commit_runs_once_in_an_attempt() {
    let harness = Harness::new();
    let ((first, second), capture) = captured(|| {
        with_candidate(&harness, |cx, workspace, candidate| {
            let first = cx.check(workspace, candidate, &greeting_checks()).unwrap();
            let second = cx.check(workspace, candidate, &greeting_checks()).unwrap();
            (first, second)
        })
    });
    assert_eq!(first, second);
    assert!(matches!(first, Verdict::Pass(_)));
    assert_eq!(starts_of(&harness, "check-greeting").len(), 1);
    assert_eq!(capture.named("check.reused").len(), 1);
}

#[test]
fn a_check_passed_in_an_earlier_attempt_is_not_run_again() {
    let harness = Harness::new();
    let first = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_hand_back,
        &first,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
    let second = harness.claim_next("lane");
    assert_eq!(second.attempt, 2);
    harness.plan(SessionPlan::says(lane::Submitted::Done, "already right"));
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_hand_back,
        &second,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "check-greeting").len(), 1);
    assert_eq!(starts_of(&harness, "claude").len(), 2);
    let second_tree = &starts_of(&harness, "claude")[1].dir;
    assert!(second_tree.ends_with("unit-1-a2"));
    let greeting = support::git(
        &harness.root,
        &["show", &format!("{}:{GREETING}", harness.branch(1))],
    );
    assert_eq!(greeting, "hello, world");
}

#[test]
fn a_gate_check_is_told_the_state_dir_unit_and_attempt_it_checks() {
    let harness = Harness::new();
    let (verdict, unit) = with_candidate(&harness, |cx, workspace, candidate| {
        (
            cx.check(workspace, candidate, &greeting_checks()).unwrap(),
            cx.unit(),
        )
    });
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    let started = &starts_of(&harness, "check-greeting")[0];
    assert_eq!(
        (
            started.env.get(lane::WF_STATE_DIR).map(String::as_str),
            started.env.get(lane::WF_UNIT).map(String::as_str),
            started.env.get(lane::WF_ATTEMPT).map(String::as_str),
        ),
        (
            harness.state_dir.to_str(),
            Some(unit.to_string().as_str()),
            Some("1"),
        )
    );
    assert_eq!(started.env["PATH"], "/usr/bin");
}
