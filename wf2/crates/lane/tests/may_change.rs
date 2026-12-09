#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::Submitted;
use lane::{
    Check, Cx, Error, Findings, MAY_CHANGE_CHECK, Said, Verdict, Workspace,
    outside_what_it_may_change,
};
use os::Observed;
use support::{
    GREETING, Harness, SessionPlan, git, greeting_checks, push_elsewhere, remote_head, starts_of,
};
use tracker::Claim;

fn gated(harness: &Harness, plan: SessionPlan, gate: &[Check]) -> (Verdict, Claim) {
    gated_after(harness, plan, gate, |workspace| workspace)
}

fn gated_after(
    harness: &Harness,
    plan: SessionPlan,
    gate: &[Check],
    meanwhile: impl FnOnce(Workspace) -> Workspace,
) -> (Verdict, Claim) {
    let claim = harness.claim("fix the greeting");
    harness.plan(plan);
    harness.os.on_stop(|_| Some(Observed::Absent));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = meanwhile(cx.workspace().unwrap());
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix it")).unwrap()
    else {
        panic!("not done");
    };
    (cx.check(&workspace, &candidate, gate).unwrap(), claim)
}

fn only(patterns: &[&str]) -> Vec<Check> {
    let mut gate = vec![Check::may_change(patterns.iter().copied()).unwrap()];
    gate.extend(greeting_checks());
    gate
}

fn refused_for(verdict: &Verdict) -> &Findings {
    let Verdict::Fail(findings) = verdict else {
        panic!("{verdict:?}");
    };
    assert_eq!(findings.check, MAY_CHANGE_CHECK);
    assert_eq!(findings.exit, None);
    findings
}

#[test]
fn a_candidate_inside_what_the_unit_may_change_passes_and_is_listed_as_checked() {
    let harness = Harness::new();
    let verdict = gated(
        &harness,
        SessionPlan::done("hello, world"),
        &only(&[GREETING]),
    )
    .0;
    let Verdict::Pass(checked) = verdict else {
        panic!("{verdict:?}");
    };
    assert_eq!(checked.checks(), [MAY_CHANGE_CHECK, "greeting"]);
}

#[test]
fn a_file_outside_fails_naming_it_and_the_later_checks_do_not_run() {
    let harness = Harness::new();
    let plan = SessionPlan {
        writes: vec![
            (String::from("notes.txt"), String::from("a stray note")),
            (String::from("todo.txt"), String::from("another")),
        ],
        ..SessionPlan::done("hello, world")
    };
    let verdict = gated(&harness, plan, &only(&[GREETING])).0;
    let findings = refused_for(&verdict);
    assert_eq!(
        findings.why,
        outside_what_it_may_change(&["notes.txt", "todo.txt"])
    );
    assert!(
        findings.why.starts_with(
            "changed files outside what this unit may change: notes.txt, todo.txt. Undo those changes, or if the unit really needs them, say so with `submit --outcome needs`"
        ),
        "{}",
        findings.why
    );
    assert_eq!(
        findings.output_tail,
        "Changed outside what this unit may change:\n  notes.txt\n  todo.txt\nThis unit may change only:\n  greeting.txt\n"
    );
    assert!(starts_of(&harness, "check-greeting").is_empty());
}

fn renamed() -> SessionPlan {
    SessionPlan {
        renames: vec![(String::from(GREETING), String::from("hello.txt"))],
        ..SessionPlan::says(Submitted::Done, "renamed the greeting")
    }
}

#[test]
fn a_rename_counts_the_path_it_left() {
    let harness = Harness::new();
    let verdict = gated(&harness, renamed(), &only(&["hello.txt"])).0;
    assert_eq!(
        refused_for(&verdict).why,
        outside_what_it_may_change(&[GREETING])
    );
}

#[test]
fn a_rename_counts_the_path_it_came_to() {
    let harness = Harness::new();
    let verdict = gated(&harness, renamed(), &only(&[GREETING])).0;
    assert_eq!(
        refused_for(&verdict).why,
        outside_what_it_may_change(&["hello.txt"])
    );
}

#[test]
fn a_deletion_outside_is_caught() {
    let harness = Harness::new();
    let plan = SessionPlan {
        removes: vec![String::from(GREETING)],
        ..SessionPlan::writes("src.txt", "kept")
    };
    let verdict = gated(&harness, plan, &only(&["src*"])).0;
    assert_eq!(
        refused_for(&verdict).why,
        outside_what_it_may_change(&[GREETING])
    );
}

#[test]
fn a_replay_returns_the_recorded_verdict_without_asking_git_again() {
    let harness = Harness::new();
    let plan = SessionPlan {
        writes: vec![(String::from("notes.txt"), String::from("stray"))],
        ..SessionPlan::done("hello, world")
    };
    let gate = only(&[GREETING]);
    let (first, claim) = gated(&harness, plan, &gate);
    refused_for(&first);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.repo.root = harness.dir.path().join("no-such-repo");
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix it")).unwrap()
    else {
        panic!("not done");
    };
    assert_eq!(cx.check(&workspace, &candidate, &gate).unwrap(), first);
}

#[test]
fn a_pattern_that_does_not_parse_is_refused_where_it_is_declared_and_named() {
    let error = Check::may_change(["src/toy/*.py", "src/[unclosed"]).unwrap_err();
    assert!(
        matches!(&error, Error::BadPattern { pattern, .. } if pattern == "src/[unclosed"),
        "{error:?}"
    );
    assert!(
        error
            .to_string()
            .starts_with("the pattern \"src/[unclosed\" of what a unit may change does not parse"),
        "{error}"
    );
}

fn landed_elsewhere(harness: &Harness) -> String {
    push_elsewhere(&harness.origin, "other.txt", "another lane's work");
    git(&harness.root, &["fetch", "-q", "origin"]);
    remote_head(harness)
}

#[test]
fn another_lanes_landing_after_the_workspace_started_does_not_count() {
    let harness = Harness::new();
    let verdict = gated_after(
        &harness,
        SessionPlan::done("hello, world"),
        &only(&[GREETING]),
        |workspace| {
            landed_elsewhere(&harness);
            workspace
        },
    )
    .0;
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
}

#[test]
fn a_work_tree_behind_its_base_counts_only_its_own_changes() {
    let harness = Harness::new();
    let verdict = gated_after(
        &harness,
        SessionPlan::done("hello, world"),
        &only(&[GREETING]),
        |workspace| Workspace {
            base: landed_elsewhere(&harness),
            ..workspace
        },
    )
    .0;
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
}

fn after_git(commands: &[&[&str]]) -> SessionPlan {
    SessionPlan {
        git_first: commands
            .iter()
            .map(|args| args.iter().map(|arg| String::from(*arg)).collect())
            .collect(),
        ..SessionPlan::done("hello, world")
    }
}

fn brought_up_to_date(commands: &[&[&str]]) -> Verdict {
    let harness = Harness::new();
    gated_after(
        &harness,
        after_git(commands),
        &only(&[GREETING]),
        |workspace| {
            let tip = landed_elsewhere(&harness);
            assert_ne!(workspace.base, tip);
            workspace
        },
    )
    .0
}

#[test]
fn a_session_that_rebases_onto_a_newer_remote_is_charged_only_for_its_own_changes() {
    let verdict = brought_up_to_date(&[&["rebase", "-q", "origin/main"]]);
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
}

#[test]
fn a_session_that_merges_a_newer_remote_is_charged_only_for_its_own_changes() {
    let verdict = brought_up_to_date(&[&[
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "bring in the remote",
        "origin/main",
    ]]);
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
}

#[test]
fn a_rebased_session_is_still_charged_for_its_own_stray_file() {
    let harness = Harness::new();
    let plan = SessionPlan {
        writes: vec![(String::from("notes.txt"), String::from("stray"))],
        ..after_git(&[&["rebase", "-q", "origin/main"]])
    };
    let verdict = gated_after(&harness, plan, &only(&[GREETING]), |workspace| {
        landed_elsewhere(&harness);
        workspace
    })
    .0;
    assert_eq!(
        refused_for(&verdict).why,
        outside_what_it_may_change(&["notes.txt"])
    );
}

#[test]
fn without_a_remote_tracking_tip_the_workspace_base_is_diffed_from_and_recorded() {
    let harness = Harness::new();
    let plan = SessionPlan {
        writes: vec![(String::from("notes.txt"), String::from("stray"))],
        ..SessionPlan::done("hello, world")
    };
    let mut base = String::new();
    let verdict = gated_after(&harness, plan, &only(&[GREETING]), |workspace| {
        git(
            &harness.root,
            &["update-ref", "-d", "refs/remotes/origin/main"],
        );
        base.clone_from(&workspace.base);
        workspace
    })
    .0;
    assert_eq!(
        refused_for(&verdict).why,
        outside_what_it_may_change(&["notes.txt"])
    );
    let recorded: String = harness
        .sql()
        .query_row(
            "SELECT result FROM effect WHERE kind = 'check' ORDER BY seq LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let recorded: serde_json::Value = serde_json::from_str(&recorded).unwrap();
    assert_eq!(recorded["diffed_from"], base.as_str());
}
