#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use jiff::SignedDuration;
use jobs::{Jobs, Request};
use lane::{Clock, Cx, Judged, MAY_CHANGE_CHECK, Measured, RunCheck};
use machines::Machine;
use os::How;
use support::{
    Harness, SessionPlan, exited, fix_and_gate_with, gate_within_greeting, landing_checks,
    push_elsewhere, remote_head, run_check,
};
use tracker::{CheckVerdict, CommitTree, RunId, Tracker, UnitId};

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
fn replay_measures_each_round_at_its_own_commit_even_after_the_next_edit() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let claim = harness.claim("measure two rounds");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let checks = [run_check("suite", "suite")];
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let first = cx.measure(&workspace, &checks).unwrap();
    support::git(&workspace.path, &["commit", "--allow-empty", "-m", "next"]);
    let second = cx.measure(&workspace, &checks).unwrap();
    assert_ne!(first[0].commit, second[0].commit);
    drop(cx);

    let mut replay = Cx::new(&mut setup, &claim);
    let workspace = replay.workspace().unwrap();
    assert_eq!(replay.measure(&workspace, &checks).unwrap(), first);
    assert_eq!(replay.measure(&workspace, &checks).unwrap(), second);
    assert_eq!(check_runs(&harness).len(), 2);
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

fn commits_elsewhere(harness: &Harness, count: usize) -> Vec<String> {
    (0..count)
        .map(|at| {
            push_elsewhere(&harness.origin, "other.txt", &format!("change {at}"));
            remote_head(harness)
        })
        .collect()
}

#[test]
fn a_killed_search_resumes_the_commit_it_was_at_and_checks_out_no_earlier_one() {
    let harness = Harness::new();
    let commits = commits_elsewhere(&harness, 3);
    harness.check_ends("suite", vec![exited(0)]);
    let claim = harness.claim("measure two commits");
    let measures_both = |cx: &mut Cx<'_>| {
        let workspace = cx.workspace_at_tip()?;
        let suite = [run_check("suite", "suite")];
        let mut measured = cx.measure_at(&workspace, &commits[0], &suite)?;
        measured.extend(cx.measure_at(&workspace, &commits[1], &suite)?);
        Ok::<_, lane::Stop>(measured)
    };
    let second_tree = format!("rev-parse {}^{{tree}}", commits[1]);
    assert!(support::killed_after(
        move |command| command.contains(&second_tree),
        || {
            let mut store = harness.store();
            let mut setup = harness.setup(&mut store, &harness.worker);
            measures_both(&mut Cx::new(&mut setup, &claim)).unwrap();
        }
    ));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let (measured, seen) =
        support::captured(|| measures_both(&mut Cx::new(&mut setup, &claim)).unwrap());
    let judged: Vec<(&str, &Judged)> = measured
        .iter()
        .map(|one| (one.commit.as_str(), &one.judged))
        .collect();
    assert_eq!(
        judged,
        [
            (commits[0].as_str(), &Judged::Pass),
            (commits[1].as_str(), &Judged::Pass)
        ]
    );
    let ran_on = |commit: &str| {
        seen.named("git.run")
            .iter()
            .any(|ran| ran["args"].contains(commit))
    };
    assert!(ran_on(&commits[1]), "the second commit's check was resumed");
    assert!(
        !ran_on(&commits[0]),
        "the first commit was checked out again under the second one's check"
    );
}

#[test]
fn a_tree_on_a_branch_is_never_moved_to_another_commit() {
    let harness = Harness::new();
    let commits = commits_elsewhere(&harness, 2);
    let claim = harness.claim("measure from a branch");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let refused = cx
        .measure_at(&workspace, &commits[0], &[run_check("suite", "suite")])
        .unwrap_err();
    assert!(
        refused.to_string().contains("cx.workspace_at_tip"),
        "{refused}"
    );
    assert_eq!(
        support::git(&workspace.path, &["rev-parse", "HEAD"]),
        workspace.head
    );
}

#[test]
fn commits_since_a_pass_go_back_to_the_newest_ancestor_whose_latest_verdict_is_a_pass() {
    let harness = Harness::new();
    let commits = commits_elsewhere(&harness, 4);
    let suite = run_check("suite", "suite");
    let judges = |at: usize, code: i32| {
        harness.check_ends("suite", vec![exited(code)]);
        let claim = harness.claim("judge one commit");
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace_at_tip().unwrap();
        let since = cx.since_pass(&workspace, &suite, None).unwrap();
        cx.measure_at(&workspace, &commits[at], std::slice::from_ref(&suite))
            .unwrap();
        harness.clock.advance(jiff::SignedDuration::from_secs(1));
        since.map(|since| (since.passed, since.oldest_first))
    };
    let since = |at: usize| Some((commits[at].clone(), commits[at + 1..].to_vec()));
    assert_eq!(judges(0, 0), None);
    assert_eq!(judges(2, 0), since(0));
    assert_eq!(judges(2, 1), since(2));
    assert_eq!(judges(3, 0), since(0));
    assert_eq!(judges(1, 0), since(0), "the tip is taken as red");
}

#[test]
fn the_latest_of_a_commits_check_and_stack_gate_verdicts_decides_whether_it_passed() {
    let harness = Harness::new();
    let commits = commits_elsewhere(&harness, 4);
    let suite = run_check("suite", "suite");
    let stack_gate = run_check("suite", "locked suite");
    let stack_gated = |at: usize, run: Option<RunId>, command: &str, how: How| {
        harness.clock.advance(SignedDuration::from_secs(1));
        harness.check_ends(command, vec![support::ended(how)]);
        let now = harness.clock.now();
        let request = Request {
            merge_check: false,
            sandbox: None,
            command: run_check("suite", command).command,
            dir: harness.root.clone(),
            env: Default::default(),
            output_dir: harness.state_dir.join(lane::JOBS_DIR),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            stop_timeout: Duration::from_secs(1),
            time_limit: None,
            tag: Some(lane::stack_gate_job_tag(run, &commits[at], now)),
        };
        let mut store = harness.store();
        let mut jobs = Jobs::new(&mut store, &*harness.os);
        let id = jobs.launch(&request, "stack-lander", now).unwrap().id;
        assert!(jobs.observe(id, now).unwrap().state.is_final());
    };
    let checked = |at: usize, code: i32| {
        harness.clock.advance(SignedDuration::from_secs(1));
        harness.check_ends("suite", vec![exited(code)]);
        let claim = harness.claim("judge one commit");
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace_at_tip().unwrap();
        cx.measure_at(&workspace, &commits[at], std::slice::from_ref(&suite))
            .unwrap();
    };
    let since = |stack_gate: Option<&RunCheck>| {
        let claim = harness.claim("search");
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace_at_tip().unwrap();
        cx.since_pass(&workspace, &suite, stack_gate)
            .unwrap()
            .map(|since| (since.passed, since.oldest_first))
    };
    let from = |at: usize| Some((commits[at].clone(), commits[at + 1..].to_vec()));
    let passes = How::Exited { code: 0 };

    stack_gated(0, None, "locked suite", passes);
    assert_eq!(since(Some(&stack_gate)), from(0), "gated by hand");
    assert_eq!(since(None), None, "no stack gate was named");
    stack_gated(1, None, "another suite", passes);
    assert_eq!(since(Some(&stack_gate)), from(0), "another command");
    stack_gated(2, Some(RunId(3)), "locked suite", passes);
    assert_eq!(since(Some(&stack_gate)), from(2), "gated by a run's lander");
    stack_gated(2, None, "locked suite", How::OutOfMemory);
    assert_eq!(
        since(Some(&stack_gate)),
        from(2),
        "a killed gate says nothing"
    );
    checked(2, 1);
    assert_eq!(since(Some(&stack_gate)), from(0), "a later check failed");
    stack_gated(2, None, "locked suite", passes);
    assert_eq!(
        since(Some(&stack_gate)),
        from(2),
        "a later stack gate passed"
    );
    stack_gated(2, None, "locked suite", How::Exited { code: 1 });
    assert_eq!(
        since(Some(&stack_gate)),
        from(0),
        "a later stack gate failed"
    );
}
