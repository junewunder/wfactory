#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Clock, Cx, Judged, MAY_CHANGE_CHECK, Measured};
use support::{
    Harness, SessionPlan, exited, fix_and_gate_with, gate_within_greeting, landing_checks,
    push_elsewhere, remote_head, run_check,
};
use tracker::{CheckVerdict, CommitTree, Tracker, UnitId};

type Row = (String, String, Option<String>, String, i64);

fn check_runs(harness: &Harness) -> Vec<Row> {
    harness
        .sql()
        .prepare(
            "SELECT check_name, commit_id, tree_id, verdict, unit FROM check_run ORDER BY effect",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn tree_of(harness: &Harness, commit: &str) -> String {
    support::git(&harness.root, &["rev-parse", &format!("{commit}^{{tree}}")])
}

fn land_one(harness: &Harness) -> (String, String) {
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let (workspace, checked) = fix_and_gate_with(&mut cx, &claim.unit, &gate_within_greeting())
        .unwrap()
        .unwrap();
    push_elsewhere(&harness.origin, "other.txt", "from elsewhere");
    let landed = cx
        .land(&workspace, checked.clone(), &landing_checks())
        .unwrap()
        .unwrap();
    (checked.commit().to_owned(), landed.commit().to_owned())
}

fn measure_tip(harness: &Harness) -> Vec<Measured> {
    let mut store = harness.store();
    Tracker::new(&mut store)
        .add("measure the tip", "", "measure", harness.clock.now())
        .unwrap();
    drop(store);
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    cx.measure(
        &workspace,
        &[
            run_check("suite", "suite"),
            run_check("greeting", "check-greeting"),
        ],
    )
    .unwrap()
}

#[test]
fn gate_landing_and_measured_runs_all_appear_in_the_view_at_the_commit_each_judged() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let (candidate, landed) = land_one(&harness);
    assert_ne!(candidate, landed, "the landing rebased onto a moved remote");
    let measured = measure_tip(&harness);
    assert_eq!(remote_head(&harness), landed);
    let text = String::from;
    let at_candidate = Some(tree_of(&harness, &candidate));
    let at_landed = Some(tree_of(&harness, &landed));
    assert_eq!(
        check_runs(&harness),
        vec![
            (
                text(MAY_CHANGE_CHECK),
                candidate.clone(),
                at_candidate.clone(),
                text("pass"),
                1
            ),
            (
                text("greeting"),
                candidate.clone(),
                at_candidate,
                text("pass"),
                1
            ),
            (
                text("greeting"),
                landed.clone(),
                at_landed.clone(),
                text("pass"),
                1
            ),
            (
                text("suite"),
                landed.clone(),
                at_landed.clone(),
                text("pass"),
                1
            ),
            (
                text("suite"),
                landed.clone(),
                at_landed.clone(),
                text("pass"),
                2
            ),
            (
                text("greeting"),
                landed.clone(),
                at_landed.clone(),
                text("pass"),
                2
            ),
        ]
    );
    assert_eq!(
        measured,
        vec![
            Measured {
                check: text("suite"),
                commit: landed.clone(),
                tree: at_landed.clone(),
                judged: Judged::Pass,
                output_tail: None,
            },
            Measured {
                check: text("greeting"),
                commit: landed.clone(),
                tree: at_landed,
                judged: Judged::Pass,
                output_tail: None,
            },
        ]
    );
}

#[test]
fn a_failing_measurement_is_recorded_with_its_output_and_lands_nothing() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(1)]);
    let before = remote_head(&harness);
    let measured = measure_tip(&harness);
    assert_eq!(remote_head(&harness), before);
    assert_eq!(measured.len(), 2);
    assert_eq!(measured[0].check, "suite");
    assert_eq!(measured[0].commit, before);
    assert!(
        matches!(measured[0].judged, Judged::Fail { exit: Some(1), .. }),
        "{measured:?}"
    );
    assert!(measured[0].output_tail.is_some(), "{measured:?}");
    let verdicts: Vec<(String, String)> = check_runs(&harness)
        .into_iter()
        .map(|row| (row.0, row.3))
        .collect();
    assert_eq!(
        verdicts,
        vec![
            (String::from("suite"), String::from("fail")),
            (String::from("greeting"), String::from("fail")),
        ],
        "the greeting is still the seed's, so its check fails on the tip"
    );
}

#[test]
fn the_latest_verdict_of_a_check_falls_back_to_the_newest_ancestor_that_has_one() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let (_, landed) = land_one(&harness);
    push_elsewhere(&harness.origin, "later.txt", "later");
    let tip = remote_head(&harness);
    let ancestry = support::git(
        &harness.origin,
        &["rev-list", "--no-commit-header", "--format=%H %T", &tip],
    );
    let mut store = harness.store();
    let latest = Tracker::new(&mut store)
        .latest_checks(ancestry.lines().map(|line| {
            let (commit, tree) = line.split_once(' ').unwrap();
            CommitTree { commit, tree }
        }))
        .unwrap();
    let found: Vec<(&str, Option<CheckVerdict>, &str, u32, UnitId)> = latest
        .iter()
        .map(|one| {
            (
                one.check.as_str(),
                one.verdict,
                one.commit.as_str(),
                one.commits_back,
                one.unit,
            )
        })
        .collect();
    assert_eq!(
        found,
        vec![
            (
                "greeting",
                Some(CheckVerdict::Pass),
                landed.as_str(),
                1,
                UnitId(1)
            ),
            (
                "suite",
                Some(CheckVerdict::Pass),
                landed.as_str(),
                1,
                UnitId(1)
            ),
        ],
        "the gate's verdicts at the candidate are not on the branch, and may change has none there"
    );
}

#[test]
fn a_measurement_judges_the_commit_the_work_tree_is_at_now() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let mut store = harness.store();
    Tracker::new(&mut store)
        .add("measure after a commit", "", "measure", harness.clock.now())
        .unwrap();
    drop(store);
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    std::fs::write(workspace.path.join("made.txt"), "made").unwrap();
    support::git(&workspace.path, &["add", "-A"]);
    support::git(
        &workspace.path,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@localhost",
            "commit",
            "-q",
            "-m",
            "made",
        ],
    );
    let moved = support::git(&workspace.path, &["rev-parse", "HEAD"]);
    assert_ne!(moved, workspace.head);
    let measured = cx
        .measure(&workspace, &[run_check("suite", "suite")])
        .unwrap();
    assert_eq!(measured[0].commit, moved);
    assert_eq!(measured[0].judged, Judged::Pass);
}

#[test]
fn a_measuring_units_second_attempt_measures_the_tip_as_it_is_then() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0), exited(0)]);
    Tracker::new(&mut harness.store())
        .add("measure the tip", "", "measure", harness.clock.now())
        .unwrap();
    let mut measured_at = Vec::new();
    for attempt in 1..=2 {
        let claim = harness.claim_next("lane");
        assert_eq!(claim.attempt, attempt);
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace_at_tip().unwrap();
        let measured = cx
            .measure(&workspace, &[run_check("suite", "suite")])
            .unwrap();
        measured_at.push((measured[0].commit.clone(), remote_head(&harness)));
        drop(cx);
        Tracker::new(&mut store)
            .release(claim.unit.id, attempt, "measure again", harness.clock.now())
            .unwrap();
        push_elsewhere(&harness.origin, "other.txt", &format!("moved {attempt}"));
    }
    assert_ne!(measured_at[0].0, measured_at[1].0);
    for (measured, tip) in &measured_at {
        assert_eq!(
            measured, tip,
            "each attempt measured the tip when it started"
        );
    }
}

#[test]
fn an_attempt_that_asks_for_both_kinds_of_tree_is_stopped_naming_both() {
    let harness = Harness::new();
    for (first, then) in [
        ("workspace", "workspace_at_tip"),
        ("workspace_at_tip", "workspace"),
    ] {
        let claim = harness.claim("measure, then work");
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let tree = |cx: &mut Cx<'_>, kind: &str| match kind {
            "workspace" => cx.workspace(),
            _ => cx.workspace_at_tip(),
        };
        tree(&mut cx, first).unwrap();
        let refused = tree(&mut cx, then).unwrap_err();
        assert_eq!(
            refused.to_string(),
            format!(
                "unit {} attempt 1 asked for {then} after {first}: both make the attempt's one work tree, so an attempt calls one of cx.workspace and cx.workspace_at_tip, never both",
                claim.unit.id
            )
        );
        assert!(matches!(
            lane::settle_of(&Err(refused)),
            lane::Settle::Escalate { .. }
        ));
    }
}
