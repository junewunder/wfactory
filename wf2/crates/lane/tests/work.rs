#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use jiff::SignedDuration;
use jobs::{Jobs, Request};
use lane::{Clock, Cx, Error, Mode, Outcome, Programs, Stop, Verdict};
use machines::Machine;
use machines::task::State;
use os::Observed;
use support::{Harness, SessionPlan, ask, check, exited, outcome_of, outcome_of_land, starts_of};
use tracker::{Task, Tracker};

fn write_and_land(cx: &mut Cx<'_>, task: &Task) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let candidate = match outcome_of(cx.session(&workspace, &ask(&task.body))?) {
        Ok(outcome) => return Ok(outcome),
        Err(lane::Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    match cx.check(&workspace, &candidate, &[check("suite", "suite")])? {
        Verdict::Pass(checked) => Ok(outcome_of_land(cx.land(&workspace, checked, &[])?)),
        other => Ok(Outcome::HandedBack {
            why: format!("{other:?}"),
        }),
    }
}

fn programs() -> Programs {
    Programs::new().with("task", write_and_land)
}

fn add(harness: &Harness, title: &str, kind: &str) {
    Tracker::new(&mut harness.store())
        .add(title, &format!("write {title}"), kind, harness.clock.now())
        .unwrap();
}

fn tasks(harness: &Harness) -> Vec<Task> {
    Tracker::new(&mut harness.store()).list(None).unwrap()
}

fn work(harness: &Harness, mode: Mode) -> Vec<lane::Settled> {
    let mut store = harness.store();
    lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &programs(),
        mode,
    )
    .unwrap()
}

#[test]
fn a_queue_of_three_is_worked_to_empty_in_order() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    for name in ["a", "b", "c"] {
        add(&harness, name, "task");
        harness.plan(SessionPlan::writes(&format!("{name}.txt"), name));
    }
    let settled = work(&harness, Mode::UntilEmpty);
    assert_eq!(settled.len(), 3);
    assert!(
        settled
            .iter()
            .all(|one| matches!(one.ended, Ok(Outcome::Landed(_)))),
        "{settled:?}"
    );
    assert!(tasks(&harness).iter().all(|task| task.state == State::Done));
    assert_eq!(
        support::git(&harness.origin, &["log", "--format=%s", "main"]),
        "task 3: c\ntask 2: b\ntask 1: a\nseed"
    );
    assert!(work(&harness, Mode::UntilEmpty).is_empty());
}

#[test]
fn a_kind_with_no_program_is_escalated_and_the_lane_carries_on() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness, "review it", "review");
    add(&harness, "a", "task");
    harness.plan(SessionPlan::writes("a.txt", "a"));
    let settled = work(&harness, Mode::UntilEmpty);
    assert!(
        matches!(&settled[0].ended, Err(Stop::NoProgram { kind }) if kind == "review"),
        "{settled:?}"
    );
    let (task, transitions) = Tracker::new(&mut harness.store())
        .show(tracker::TaskId(1))
        .unwrap();
    assert_eq!(task.state, State::Stuck);
    assert_eq!(
        transitions.last().unwrap().note,
        "no program for kind review"
    );
    assert_eq!(tasks(&harness)[1].state, State::Done);
}

#[test]
fn once_works_one_task_and_returns() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness, "a", "task");
    add(&harness, "b", "task");
    harness.plan(SessionPlan::writes("a.txt", "a"));
    assert_eq!(work(&harness, Mode::Once).len(), 1);
    let states: Vec<State> = tasks(&harness).iter().map(|task| task.state).collect();
    assert_eq!(states, [State::Done, State::Queued]);
}

#[test]
fn after_a_crash_mid_session_the_next_lane_resumes_that_attempt_before_claiming_another() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness, "a", "task");
    add(&harness, "b", "task");
    harness.plan(SessionPlan {
        then: vec![Observed::Running { pid: 3 }, exited(0)],
        ..SessionPlan::writes("a.txt", "a")
    });
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            panic!("the lane died while its session ran");
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| work(&harness, Mode::UntilEmpty)));
    assert!(crashed.is_err());
    harness.clock.clear_on_sleep();
    harness.plan(SessionPlan::writes("b.txt", "b"));
    let settled = work(&harness, Mode::UntilEmpty);
    assert_eq!(settled.len(), 2);
    let worked: Vec<(i64, u32)> = tasks(&harness)
        .iter()
        .map(|task| (task.id.0, task.attempt))
        .collect();
    assert_eq!(worked, [(1, 1), (2, 1)]);
    assert!(tasks(&harness).iter().all(|task| task.state == State::Done));
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 2);
    assert!(sessions[0].dir.ends_with("task-1-a1"));
    assert!(sessions[1].dir.ends_with("task-2-a1"));
    assert_eq!(
        support::git(&harness.origin, &["log", "--format=%s", "main"]),
        "task 2: b\ntask 1: a\nseed"
    );
}

fn sleeper(harness: &Harness, store: &mut store::Store, tag: &str, dir: &std::path::Path) {
    let request = Request {
        command: vec![String::from("sleeper")],
        dir: dir.to_path_buf(),
        env: BTreeMap::new(),
        output_dir: harness.state_dir.join("jobs"),
        memory_max: None,
        stop_timeout: Duration::from_secs(1),
        tag: Some(tag.to_owned()),
    };
    std::fs::create_dir_all(&request.output_dir).unwrap();
    Jobs::new(store, &*harness.os)
        .launch(&request, "lane", harness.clock.now())
        .unwrap();
}

#[test]
fn tidy_stops_and_removes_what_a_lapsed_attempt_left_and_keeps_the_live_one() {
    let harness = Harness::new();
    harness.check_ends("sleeper", vec![Observed::Running { pid: 9 }]);
    harness.os.on_stop(|_| Some(Observed::Absent));
    add(&harness, "a", "task");
    let mut store = harness.store();
    let old = harness.claim_next("old");
    let old_tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &old).workspace().unwrap().path
    };
    sleeper(&harness, &mut store, "t1.a1.s1", &old_tree);
    harness.clock.advance(SignedDuration::from_mins(31));
    let new = harness.claim_next("new");
    assert_eq!(new.attempt, 2);
    let new_tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &new).workspace().unwrap().path
    };
    sleeper(&harness, &mut store, "t1.a2.s1", &new_tree);
    assert!(
        !old_tree.exists(),
        "the new attempt's workspace takes the branch from the old one"
    );
    support::git(
        &harness.root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            old_tree.to_str().unwrap(),
            "HEAD",
        ],
    );
    let mut setup = harness.setup(&mut store, &harness.worker);
    let (tidied, capture) = support::captured(|| lane::tidy(&mut setup).unwrap());
    let jobs = Jobs::new(&mut store, &*harness.os).list(None).unwrap();
    assert_eq!(tidied.stopped, vec![jobs[0].id]);
    assert_eq!(tidied.removed, vec![old_tree.clone()]);
    assert!(jobs[0].state.is_final(), "{:?}", jobs[0].state);
    assert_eq!(jobs[1].state, machines::job::State::Running);
    assert_eq!(harness.os.stops(), vec![jobs[0].name.clone()]);
    assert!(!old_tree.exists());
    assert!(new_tree.is_dir());
    assert!(!support::git(&harness.root, &["worktree", "list"]).contains("task-1-a1"));
    assert_eq!(capture.named("tidy.stopped").len(), 1);
    assert_eq!(capture.named("tidy.removed").len(), 1);
}

#[test]
fn tidy_leaves_a_job_it_already_asked_to_stop_alone_until_it_is_gone() {
    let harness = Harness::new();
    harness.check_ends("sleeper", vec![Observed::Running { pid: 9 }]);
    harness.os.on_stop(|_| None);
    add(&harness, "a", "task");
    let mut store = harness.store();
    let lapsed = harness.claim_next("lane");
    let tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &lapsed).workspace().unwrap().path
    };
    sleeper(&harness, &mut store, "t1.a1.s1", &tree);
    harness.clock.advance(SignedDuration::from_mins(31));
    let mut setup = harness.setup(&mut store, &harness.worker);
    let first = lane::tidy(&mut setup).unwrap();
    let second = lane::tidy(&mut setup).unwrap();
    assert_eq!(first.stopped.len(), 1);
    assert!(second.stopped.is_empty(), "{second:?}");
    let jobs = Jobs::new(&mut store, &*harness.os).list(None).unwrap();
    assert_eq!(jobs[0].state, machines::job::State::Stopping);
}

#[test]
fn a_second_lane_by_the_same_name_is_refused_until_the_first_is_gone() {
    let harness = Harness::new();
    let first = lane::hold_name(&harness.state_dir, "night").unwrap();
    assert!(first.path().ends_with("lanes/night.lock"));
    let refused = lane::hold_name(&harness.state_dir, "night").unwrap_err();
    assert!(matches!(&refused, Error::NameTaken { holder } if holder == "night"));
    assert_eq!(
        refused.to_string(),
        "a lane named night is already running here"
    );
    let other = lane::hold_name(&harness.state_dir, "day").unwrap();
    drop(first);
    let again = lane::hold_name(&harness.state_dir, "night").unwrap();
    drop((again, other));
}

static TOLD: std::sync::Mutex<Vec<Option<lane::PreviousAttempt>>> =
    std::sync::Mutex::new(Vec::new());

fn told_and_land(cx: &mut Cx<'_>, task: &Task) -> Result<Outcome, Stop> {
    TOLD.lock().unwrap().push(cx.previous_attempt()?);
    write_and_land(cx, task)
}

#[test]
fn the_next_attempt_starts_from_the_work_a_handed_back_attempt_left_and_is_told_how_it_ended() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness, "a", "task");
    harness.plan(SessionPlan {
        writes: vec![(String::from("half.txt"), String::from("half"))],
        ..SessionPlan::says(lane::Submitted::HandsBack, "ran out of road")
    });
    harness.plan(SessionPlan {
        copies: vec![(String::from("half.txt"), String::from("whole.txt"))],
        ..SessionPlan::writes("a.txt", "a")
    });
    let mut store = harness.store();
    let settled = lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("task", told_and_land),
        Mode::UntilEmpty,
    )
    .unwrap();
    assert_eq!(settled.len(), 2, "{settled:?}");
    assert!(
        matches!(settled[1].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(support::remote_file(&harness, "whole.txt"), "half");
    let left = support::git(&harness.origin, &["rev-parse", "main~1"]);
    let told = TOLD.lock().unwrap().clone();
    assert_eq!(
        told,
        vec![
            None,
            Some(lane::PreviousAttempt {
                attempt: 1,
                said: "hands_back",
                text: String::from("ran out of road"),
                kept: Some(left),
            })
        ]
    );
}

#[test]
fn tidy_commits_the_work_a_lapsed_attempt_left_once_its_jobs_are_gone_then_removes_the_tree() {
    let harness = Harness::new();
    harness.check_ends("sleeper", vec![Observed::Running { pid: 9 }]);
    harness.os.on_stop(|_| None);
    add(&harness, "a", "task");
    let mut store = harness.store();
    let lapsed = harness.claim_next("lane");
    let tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &lapsed).workspace().unwrap().path
    };
    std::fs::write(tree.join("half.txt"), "half").unwrap();
    sleeper(&harness, &mut store, "t1.a1.s1", &tree);
    harness.clock.advance(SignedDuration::from_mins(31));
    let mut setup = harness.setup(&mut store, &harness.worker);
    let first = lane::tidy(&mut setup).unwrap();
    assert!(first.removed.is_empty(), "{first:?}");
    assert_eq!(
        std::fs::read_to_string(tree.join("half.txt")).unwrap(),
        "half"
    );
    let job = Jobs::new(setup.store, &*harness.os).list(None).unwrap()[0].clone();
    harness.os.set(&job.name, Observed::Absent);
    let second = lane::tidy(&mut setup).unwrap();
    assert_eq!(second.removed, vec![tree.clone()]);
    assert!(!tree.exists());
    assert_eq!(
        support::git(&harness.root, &["log", "-1", "--format=%B", "wf/task-1"]),
        "task 1: a\n\nWork left by attempt 1, whose claim ended."
    );
    assert_eq!(
        support::git(&harness.root, &["show", "wf/task-1:half.txt"]),
        "half"
    );
}

#[test]
fn a_new_attempt_that_takes_the_branch_from_a_lapsed_tree_keeps_the_work_left_in_it() {
    let harness = Harness::new();
    add(&harness, "a", "task");
    let mut store = harness.store();
    let lapsed = harness.claim_next("old");
    let old_tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &lapsed).workspace().unwrap().path
    };
    std::fs::write(old_tree.join("half.txt"), "half").unwrap();
    harness.clock.advance(SignedDuration::from_mins(31));
    let next = harness.claim_next("new");
    let new_tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &next).workspace().unwrap().path
    };
    assert!(!old_tree.exists());
    assert_eq!(
        std::fs::read_to_string(new_tree.join("half.txt")).unwrap(),
        "half"
    );
    assert_eq!(
        support::git(&harness.root, &["log", "-1", "--format=%B", "wf/task-1"]),
        "task 1: a\n\nWork left by attempt 1, kept when attempt 2 took the branch."
    );
}
