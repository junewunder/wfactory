#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use jiff::SignedDuration;
use jobs::{Jobs, Request};
use lane::{Clock, Cx, Error, Mode, Outcome, Programs, Stop, Verdict};
use machines::Machine;
use machines::unit::{Event, State};
use os::Observed;
use support::{Harness, SessionPlan, ask, check, exited, outcome_of, outcome_of_land, starts_of};
use tracker::{HandOff, LanderTakes, Tracker, Unit};

fn write_and_land(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let candidate = match outcome_of(cx.session(&workspace, &ask(&unit.body))?) {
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
    Programs::new().with("unit", write_and_land)
}

fn add(harness: &Harness, title: &str, kind: &str) {
    Tracker::new(&mut harness.store())
        .add(title, &format!("write {title}"), kind, harness.clock.now())
        .unwrap();
}

fn units(harness: &Harness) -> Vec<Unit> {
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
        add(&harness, name, "unit");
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
    assert!(units(&harness).iter().all(|unit| unit.state == State::Done));
    assert_eq!(
        support::git(&harness.origin, &["log", "--format=%s", "main"]),
        "unit 3: c\nunit 2: b\nunit 1: a\nseed"
    );
    assert!(work(&harness, Mode::UntilEmpty).is_empty());
}

#[test]
fn a_kind_with_no_program_is_escalated_and_the_lane_carries_on() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness, "review it", "review");
    add(&harness, "a", "unit");
    harness.plan(SessionPlan::writes("a.txt", "a"));
    let settled = work(&harness, Mode::UntilEmpty);
    assert!(
        matches!(&settled[0].ended, Err(Stop::NoProgram { kind }) if kind == "review"),
        "{settled:?}"
    );
    let (unit, transitions) = Tracker::new(&mut harness.store())
        .show(tracker::UnitId(1))
        .unwrap();
    assert_eq!(unit.state, State::Stuck);
    assert_eq!(
        transitions.last().unwrap().note,
        "no program for kind review"
    );
    assert_eq!(units(&harness)[1].state, State::Done);
}

#[test]
fn once_works_one_unit_and_returns() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness, "a", "unit");
    add(&harness, "b", "unit");
    harness.plan(SessionPlan::writes("a.txt", "a"));
    assert_eq!(work(&harness, Mode::Once).len(), 1);
    let states: Vec<State> = units(&harness).iter().map(|unit| unit.state).collect();
    assert_eq!(states, [State::Done, State::Queued]);
}

#[test]
fn after_a_crash_mid_session_the_next_lane_resumes_that_attempt_before_claiming_another() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness, "a", "unit");
    add(&harness, "b", "unit");
    harness.plan(SessionPlan {
        then: vec![
            Observed::Running {
                pid: 3,
                memory_in_use: None,
            },
            exited(0),
        ],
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
    let worked: Vec<(i64, u32)> = units(&harness)
        .iter()
        .map(|unit| (unit.id.0, unit.attempt))
        .collect();
    assert_eq!(worked, [(1, 1), (2, 1)]);
    assert!(units(&harness).iter().all(|unit| unit.state == State::Done));
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 2);
    assert!(sessions[0].dir.ends_with("unit-1-a1"));
    assert!(sessions[1].dir.ends_with("unit-2-a1"));
    assert_eq!(
        support::git(&harness.origin, &["log", "--format=%s", "main"]),
        "unit 2: b\nunit 1: a\nseed"
    );
}

fn sleeper(harness: &Harness, store: &mut store::Store, tag: &str, dir: &std::path::Path) {
    let request = Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("sleeper")],
        dir: dir.to_path_buf(),
        env: BTreeMap::new(),
        output_dir: harness.state_dir.join("jobs"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(1),
        time_limit: None,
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
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    harness.os.on_stop(|_| Some(Observed::Absent));
    add(&harness, "a", "unit");
    let mut store = harness.store();
    let old = harness.claim_next("old");
    let old_tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &old).workspace().unwrap().path
    };
    sleeper(&harness, &mut store, "t1.a1.s1", &old_tree);
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let (tidied, capture) = support::captured(|| lane::tidy(&mut setup).unwrap());
    let jobs = Jobs::new(&mut store, &*harness.os).list(None).unwrap();
    assert_eq!(tidied.stopped, vec![jobs[0].id]);
    assert_eq!(tidied.removed, vec![old_tree.clone()]);
    assert!(jobs[0].state.is_final(), "{:?}", jobs[0].state);
    assert_eq!(harness.os.stops(), vec![jobs[0].name.clone()]);
    assert!(!old_tree.exists());
    assert!(!support::git(&harness.root, &["worktree", "list"]).contains("unit-1-a1"));
    assert_eq!(capture.named("tidy.stopped").len(), 1);
    assert_eq!(capture.named("tidy.removed").len(), 1);
    let new = harness.claim_next("new");
    assert_eq!(new.attempt, 2);
    let new_tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &new).workspace().unwrap().path
    };
    sleeper(&harness, &mut store, "t1.a2.s1", &new_tree);
    let tidied = lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert!(
        tidied.stopped.is_empty() && tidied.removed.is_empty(),
        "{tidied:?}"
    );
    let jobs = Jobs::new(&mut store, &*harness.os).list(None).unwrap();
    assert_eq!(jobs[1].state, machines::job::State::Running);
    assert!(new_tree.is_dir());
}

#[test]
fn tidy_waits_for_whoever_holds_the_trees_lock_before_it_touches_a_tree() {
    let harness = Harness::new();
    add(&harness, "a", "unit");
    let mut store = harness.store();
    let claim = harness.claim_next("lane");
    let tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &claim).workspace().unwrap().path
    };
    std::fs::write(tree.join("left.txt"), "left by the lane").unwrap();
    Tracker::new(&mut store)
        .release(
            claim.unit.id,
            claim.attempt,
            "handed back",
            harness.clock.now(),
        )
        .unwrap();
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(harness.state_dir.join(lane::TREES_LOCK))
        .unwrap();
    lock.lock().unwrap();
    let tidied = std::thread::scope(|scope| {
        let tidying = scope.spawn(|| {
            let mut store = harness.store();
            let mut setup = harness.setup(&mut store, &harness.worker);
            lane::tidy(&mut setup).unwrap()
        });
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            tree.join("left.txt").is_file(),
            "tidy touched a work tree while another process held the trees lock"
        );
        assert!(!tidying.is_finished());
        drop(lock);
        tidying.join().unwrap()
    });
    assert_eq!(tidied.removed, vec![tree.clone()]);
    assert!(!tree.exists());
    let kept = support::git(
        &harness.root,
        &["show", "--name-only", "--format=", &harness.branch(1)],
    );
    assert!(kept.contains("left.txt"), "{kept}");
}

#[test]
fn no_lane_can_remove_the_last_work_tree_between_tidys_prune_and_its_list() {
    let harness = Harness::new();
    add(&harness, "a", "unit");
    add(&harness, "b", "unit");
    let mut store = harness.store();
    let lapsed = harness.claim_next("lane");
    let live = harness.claim_next("other");
    let [stale, last] = [&lapsed, &live].map(|claim| {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, claim).workspace().unwrap().path
    });
    Tracker::new(&mut store)
        .release(lapsed.unit.id, lapsed.attempt, "", harness.clock.now())
        .unwrap();
    let lock = harness.state_dir.join(lane::TREES_LOCK);
    let root = harness.root.clone();
    let removed = last.clone();
    let asked = std::sync::Arc::new(AtomicBool::new(false));
    let asks = asked.clone();
    let tidied = support::after_each_command(
        move |command| {
            if !command.starts_with("for-each-ref") {
                return;
            }
            asks.store(true, Ordering::SeqCst);
            let other_lane = std::fs::File::open(&lock).unwrap();
            if other_lane.try_lock().is_ok() {
                let last = removed.to_str().unwrap();
                support::git(&root, &["worktree", "remove", "--force", last]);
            }
        },
        || lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap(),
    );
    assert_eq!(tidied.removed, [stale]);
    assert!(asked.load(Ordering::SeqCst));
    assert!(
        last.exists(),
        "hold the trees lock until tidy has listed the work trees: git fails to list them while the last one is being removed"
    );
}

#[test]
fn tidy_leaves_a_job_it_already_asked_to_stop_alone_until_it_is_gone() {
    let harness = Harness::new();
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    harness.os.on_stop(|_| None);
    add(&harness, "a", "unit");
    let mut store = harness.store();
    let lapsed = harness.claim_next("lane");
    let tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &lapsed).workspace().unwrap().path
    };
    sleeper(&harness, &mut store, "t1.a1.s1", &tree);
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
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

fn told_and_land(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    TOLD.lock().unwrap().push(cx.previous_attempt()?);
    write_and_land(cx, unit)
}

#[test]
fn the_next_attempt_starts_from_the_work_a_handed_back_attempt_left_and_is_told_how_it_ended() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness, "a", "unit");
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
        &Programs::new().with("unit", told_and_land),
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
    let ended_at = support::times_of(&harness, settled[0].unit, "release");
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
                ended: vec![tracker::EndedAttempt {
                    attempt: 1,
                    event: Event::Release,
                    at: ended_at[0],
                    why: String::from("ran out of road"),
                }],
                owner_said: Vec::new(),
            })
        ]
    );
}

#[test]
fn tidy_commits_the_work_a_lapsed_attempt_left_once_its_jobs_are_gone_then_removes_the_tree() {
    let harness = Harness::new();
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    harness.os.on_stop(|_| None);
    add(&harness, "a", "unit");
    let mut store = harness.store();
    let lapsed = harness.claim_next("lane");
    let tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &lapsed).workspace().unwrap().path
    };
    std::fs::write(tree.join("half.txt"), "half").unwrap();
    sleeper(&harness, &mut store, "t1.a1.s1", &tree);
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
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
        support::git(
            &harness.root,
            &["log", "-1", "--format=%B", &harness.branch(1)]
        ),
        "unit 1: a\n\nWork left by attempt 1, whose claim ended."
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:half.txt", harness.branch(1))]
        ),
        "half"
    );
}

fn edit_only_a_submodule(tree: &std::path::Path) {
    support::commit_nested_submodules(tree, tree.parent().unwrap());
    let edited = tree
        .join(support::SUBMODULE)
        .join(support::IN_EACH_SUBMODULE);
    std::fs::write(edited, "an edit no commit holds").unwrap();
}

fn assert_only_the_submodule_edit_was_left_out(harness: &Harness, capture: &support::Capture) {
    assert_eq!(
        support::git(
            &harness.root,
            &["log", "-1", "--format=%s", &harness.branch(1)]
        ),
        "hold submodules",
        "nothing was committed after the submodule was"
    );
    assert!(
        !capture
            .named("git.submodule_edits_not_committed")
            .is_empty(),
        "an edit that goes with its tree is logged"
    );
    for kept in ["run.kept_left_work", "tidy.kept_left_work"] {
        assert!(capture.named(kept).is_empty(), "{kept}");
    }
}

#[test]
fn a_unit_whose_tree_differs_only_inside_a_submodule_ends_as_its_program_said() {
    let harness = Harness::new();
    add(&harness, "a", "unit");
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let program: lane::Program = |cx, _| {
        edit_only_a_submodule(&cx.workspace()?.path);
        Ok(Outcome::HandedBack {
            why: String::from("later"),
        })
    };
    let (settled, capture) = support::captured(|| lane::run(&mut setup, program, &claim));
    assert_eq!(
        settled.settle,
        lane::Settle::Release {
            reason: String::from("later")
        }
    );
    assert_only_the_submodule_edit_was_left_out(&harness, &capture);
}

#[test]
fn tidy_removes_a_lapsed_tree_that_differs_only_inside_a_submodule() {
    let harness = Harness::new();
    add(&harness, "a", "unit");
    let mut store = harness.store();
    let lapsed = harness.claim_next("lane");
    let mut setup = harness.setup(&mut store, &harness.worker);
    let tree = Cx::new(&mut setup, &lapsed).workspace().unwrap().path;
    edit_only_a_submodule(&tree);
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
    let (tidied, capture) = support::captured(|| lane::tidy(&mut setup).unwrap());
    assert_eq!(tidied.removed, vec![tree.clone()]);
    assert!(!tree.exists());
    assert_only_the_submodule_edit_was_left_out(&harness, &capture);
}

#[test]
fn a_new_attempt_that_takes_the_branch_from_a_lapsed_tree_keeps_the_work_left_in_it() {
    let harness = Harness::new();
    add(&harness, "a", "unit");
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
        support::git(
            &harness.root,
            &["log", "-1", "--format=%B", &harness.branch(1)]
        ),
        "unit 1: a\n\nWork left by attempt 1, kept when attempt 2 took the branch."
    );
}

fn another_lane_and_the_lander_pass(
    db: &std::path::Path,
    os: &test_services::Scripted,
    clock: &dyn Clock,
    root: &std::path::Path,
    state_dir: &std::path::Path,
) {
    let mut store = store::Store::open(db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
    let worker = lane::ClaudeCode::new("haiku");
    let mut setup = lane::Setup {
        store: &mut store,
        os,
        clock,
        worker: &worker,
        named_workers: Default::default(),
        repo: lane::Repo::new(root),
        state_dir: state_dir.to_path_buf(),
        settings: lane::Settings::new(
            "other",
            vec![String::from("submit")],
            support::first_build(),
            lane::Gh::on(lane::VirtualClock::new(clock.now())),
        ),
        passed_env: BTreeMap::new(),
        prepare: None,
        watched: lane::Watched::default(),
        between_polls: None,
        kind: None,
        taken_by: None,
        scopes: None,
    };
    assert!(
        lane::work(&mut setup, &Programs::new(), Mode::Once)
            .unwrap()
            .is_empty()
    );
    assert!(
        lane::land_queue(
            &mut setup,
            lane::serial,
            &lane::LanderOf::Branch,
            Mode::Once
        )
        .unwrap()
        .is_empty()
    );
}

fn passes_while_asleep(
    harness: &Harness,
    asleep_for: SignedDuration,
    after: impl Fn(&std::path::Path, jiff::Timestamp) + Send + Sync + 'static,
) -> std::sync::Arc<AtomicBool> {
    let slept = std::sync::Arc::new(AtomicBool::new(false));
    let once = slept.clone();
    let clock = std::sync::Arc::downgrade(&harness.clock);
    let os = harness.os.clone();
    let (db, root, state_dir) = (
        harness.db.clone(),
        harness.root.clone(),
        harness.state_dir.clone(),
    );
    harness.clock.on_sleep(move |_| {
        if once.swap(true, Ordering::SeqCst) {
            return;
        }
        let clock = clock.upgrade().unwrap();
        clock.advance(asleep_for);
        another_lane_and_the_lander_pass(&db, &os, &*clock, &root, &state_dir);
        after(&db, clock.now());
    });
    slept
}

#[test]
fn a_lane_that_slept_past_its_lease_keeps_its_claim_and_its_session_and_lands() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    harness.os.on_stop(|_| Some(Observed::Absent));
    let _name = lane::hold_name(&harness.state_dir, "lane").unwrap();
    add(&harness, "a", "unit");
    let mut running = vec![
        Observed::Running {
            pid: 7,
            memory_in_use: None
        };
        4
    ];
    running.push(exited(0));
    harness.plan(SessionPlan {
        submits: Vec::new(),
        then: running,
        ..SessionPlan::writes("a.txt", "a")
    });
    let woke = harness.clock.now() + SignedDuration::from_mins(54);
    let slept = passes_while_asleep(&harness, SignedDuration::from_mins(54), |db, now| {
        let mut store = store::Store::open(db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        let session: i64 = store
            .sql()
            .unwrap()
            .query_row("SELECT id FROM effect WHERE kind = 'session'", [], |row| {
                row.get(0)
            })
            .unwrap();
        lane::submit(
            &mut store,
            tracker::UnitId(1),
            1,
            session,
            lane::Submitted::Done,
            "wrote a.txt after waking",
            now,
        )
        .unwrap();
    });
    let (settled, capture) = support::captured(|| work(&harness, Mode::Once));
    assert!(slept.load(Ordering::SeqCst));
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert!(capture.named("tidy.stopped").is_empty());
    assert!(capture.named("tidy.removed").is_empty());
    assert!(
        capture
            .named("unit.lapsed_holder_alive")
            .iter()
            .any(|fields| fields["holder"] == "lane")
    );
    let (unit, transitions) = Tracker::new(&mut harness.store())
        .show(tracker::UnitId(1))
        .unwrap();
    assert_eq!((unit.state, unit.attempt), (State::Done, 1));
    assert!(
        transitions
            .iter()
            .any(|row| row.event == machines::unit::Event::Renew && row.at >= woke),
        "{transitions:?}"
    );
    assert!(
        transitions
            .iter()
            .all(|row| row.event != machines::unit::Event::Expire && row.attempt == 1),
        "{transitions:?}"
    );
    assert_eq!(support::remote_file(&harness, "a.txt"), "a");
}

#[test]
fn a_lapsed_claim_whose_lane_is_gone_is_expired_by_the_lander_and_its_left_work_kept() {
    let harness = Harness::new();
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    harness.os.on_stop(|_| Some(Observed::Absent));
    drop(lane::hold_name(&harness.state_dir, "dead").unwrap());
    add(&harness, "a", "unit");
    let mut store = harness.store();
    let claim = harness.claim_next("dead");
    let tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &claim).workspace().unwrap().path
    };
    std::fs::write(tree.join("half.txt"), "half").unwrap();
    sleeper(&harness, &mut store, "t1.a1.s1", &tree);
    harness.clock.advance(SignedDuration::from_mins(31));
    let mut setup = harness.setup(&mut store, &harness.worker);
    assert!(
        lane::land_queue(
            &mut setup,
            lane::serial,
            &lane::LanderOf::Branch,
            Mode::Once
        )
        .unwrap()
        .is_empty()
    );
    let (unit, transitions) = Tracker::new(&mut harness.store())
        .show(tracker::UnitId(1))
        .unwrap();
    assert_eq!((unit.state, unit.attempt), (State::Queued, 1));
    let last = transitions.last().unwrap();
    assert_eq!(
        (last.event, last.actor.as_str(), last.note.as_str()),
        (machines::unit::Event::Expire, "tracker", "lease expired")
    );
    assert_eq!(harness.os.stops().len(), 1);
    assert!(!tree.exists());
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:half.txt", harness.branch(1))]
        ),
        "half"
    );
}

#[test]
fn a_claim_whose_lane_is_gone_but_whose_lease_holds_waits_for_that_lane_to_start_again() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness, "a", "unit");
    let claim = harness.claim_next("lane");
    harness.clock.advance(SignedDuration::from_mins(10));
    another_lane_and_the_lander_pass(
        &harness.db,
        &harness.os,
        &*harness.clock,
        &harness.root,
        &harness.state_dir,
    );
    assert_eq!(harness.unit(&claim).state, State::Claimed);
    assert!(harness.os.stops().is_empty());
    let _name = lane::hold_name(&harness.state_dir, "lane").unwrap();
    harness.plan(SessionPlan::writes("a.txt", "a"));
    let settled = work(&harness, Mode::Once);
    assert_eq!((settled[0].unit, settled[0].attempt), (claim.unit.id, 1));
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
}

#[test]
fn a_lane_started_again_after_its_lease_lapsed_resumes_its_claim_if_nobody_expired_it() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness, "a", "unit");
    let claim = harness.claim_next("lane");
    harness.clock.advance(SignedDuration::from_mins(54));
    let _name = lane::hold_name(&harness.state_dir, "lane").unwrap();
    harness.plan(SessionPlan::writes("a.txt", "a"));
    let settled = work(&harness, Mode::Once);
    assert_eq!((settled[0].unit, settled[0].attempt), (claim.unit.id, 1));
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
}

fn gone_once_forked_children_let_go(state_dir: &std::path::Path, holder: &str) -> bool {
    (0..lane::HOLD_TRIES).any(|_| {
        let gone = lane::holder_gone(state_dir, holder).unwrap();
        if !gone {
            std::thread::sleep(lane::HOLD_RETRY_AFTER);
        }
        gone
    })
}

#[test]
fn a_lane_is_alive_exactly_while_it_holds_its_name() {
    let harness = Harness::new();
    let state_dir = &harness.state_dir;
    assert!(lane::holder_gone(state_dir, "night").unwrap());
    let held = lane::hold_name(state_dir, "night").unwrap();
    assert!(!lane::holder_gone(state_dir, "night").unwrap());
    assert!(lane::holder_gone(state_dir, "day").unwrap());
    drop(held);
    assert!(state_dir.join("lanes/night.lock").exists());
    assert!(
        gone_once_forked_children_let_go(state_dir, "night"),
        "the name is still held after its guard was dropped"
    );
    drop(lane::hold_name(state_dir, "night").unwrap());
}

#[test]
fn a_probe_that_holds_the_lock_for_a_moment_does_not_stop_a_lane_from_starting() {
    let harness = Harness::new();
    let lanes = harness.state_dir.join(lane::LANES_DIR);
    std::fs::create_dir_all(&lanes).unwrap();
    let never_held_before = lanes.join("night.lock");
    let probing = std::fs::File::create(never_held_before).unwrap();
    probing.try_lock_shared().unwrap();
    let released = std::thread::spawn(move || {
        std::thread::sleep(lane::HOLD_RETRY_AFTER * 2);
        drop(probing);
    });
    let held = lane::hold_name(&harness.state_dir, "night");
    released.join().unwrap();
    assert!(held.is_ok(), "{held:?}");
}

fn called_off(_cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    Err(Stop::CalledOff {
        why: String::from("the owner stopped the run"),
    })
}

#[test]
fn a_job_that_will_not_stop_keeps_its_tree_and_its_unit_until_it_ends() {
    let harness = Harness::new();
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    add(&harness, "a", "unit");
    let mut store = harness.store();
    let first = harness.claim_next("lane");
    let tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &first).workspace().unwrap().path
    };
    sleeper(&harness, &mut store, "t1.a1.s9", &tree);
    let settled = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        lane::work_one(
            &mut setup,
            &Programs::new().with("unit", called_off),
            &first,
        )
    };
    assert!(
        matches!(settled.ended, Err(Stop::CalledOff { .. })),
        "{settled:?}"
    );
    assert_eq!(harness.unit(&first).state, State::Queued);
    let (tidied, capture) =
        support::captured(|| lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap());
    assert!(
        tidied.removed.is_empty(),
        "a clean tree whose job still runs is kept: {tidied:?}"
    );
    assert!(tree.is_dir());
    assert_eq!(capture.named("tidy.left_for_later").len(), 1);
    let refused = Tracker::new(&mut store)
        .claim("lane", SignedDuration::from_mins(30), harness.clock.now())
        .unwrap();
    assert!(
        matches!(&refused, Err(tracker::Wait::LeftRunning { waits }) if waits.len() == 1),
        "{refused:?}"
    );
    let job = Jobs::new(&mut store, &*harness.os).list(None).unwrap()[0].clone();
    let os = harness.os.clone();
    harness
        .clock
        .on_sleep(move |_| os.set(&job.name, exited(0)));
    let (settled, capture) = support::captured(|| {
        lane::work(
            &mut harness.setup(&mut store, &harness.worker),
            &Programs::new().with("unit", finished),
            Mode::UntilEmpty,
        )
        .unwrap()
    });
    harness.clock.clear_on_sleep();
    assert_eq!(capture.named("lane.left_running").len(), 1);
    assert_eq!(settled.len(), 1);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Finished { .. })),
        "{settled:?}"
    );
    assert_eq!(harness.unit(&first).attempt, 2);
    assert!(!tree.exists(), "tidy removed the tree once its job ended");
}

fn finished(_cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::finished("the job ended"))
}

#[test]
fn tidy_keeps_a_landing_tree_while_a_job_of_its_attempt_runs() {
    let harness = Harness::new();
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    add(&harness, "a", "unit");
    let mut store = harness.store();
    let claim = harness.claim_next("lane");
    Tracker::new(&mut store)
        .release(claim.unit.id, claim.attempt, "", harness.clock.now())
        .unwrap();
    let tree = lane::landing_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    std::fs::create_dir_all(tree.parent().unwrap()).unwrap();
    support::git(
        &harness.root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            tree.to_str().unwrap(),
            "HEAD",
        ],
    );
    sleeper(&harness, &mut store, "t1.a1.s2", &tree);
    let tidied = lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert!(tidied.removed.is_empty(), "{tidied:?}");
    assert!(tree.is_dir());
    let job = Jobs::new(&mut store, &*harness.os).list(None).unwrap()[0].clone();
    harness.os.set(&job.name, exited(0));
    let tidied = lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert_eq!(tidied.removed, vec![tree.clone()]);
}

fn workspace_of(harness: &Harness, claim: &tracker::Claim) -> PathBuf {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    Cx::new(&mut setup, claim).workspace().unwrap().path
}

fn a_leftover_with_a_job_to_stop(harness: &Harness) -> PathBuf {
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let over = harness.claim("over");
    let tree = workspace_of(harness, &over);
    let mut store = harness.store();
    sleeper(
        harness,
        &mut store,
        &format!("t{}.a{}.s1", over.unit.id.0, over.attempt),
        &tree,
    );
    Tracker::new(&mut store)
        .escalate(over.unit.id, over.attempt, "over", harness.clock.now())
        .unwrap();
    tree
}

#[test]
fn tidy_keeps_the_tree_of_a_landing_the_lander_took_after_tidy_read_the_units_until_it_is_over() {
    let harness = Harness::new();
    let leftover = a_leftover_with_a_job_to_stop(&harness);
    let claim = harness.claim("lands");
    let commit = support::git(&harness.root, &["rev-parse", "HEAD"]);
    let tree = lane::landing_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    let taken = std::cell::OnceCell::new();
    let tidied = support::tidy_with_a_job_to_stop_while(&harness, || {
        let mut store = harness.store();
        let mut tracker = Tracker::new(&mut store);
        let now = harness.clock.now();
        let hand_off = HandOff {
            commit: commit.clone(),
            base: commit.clone(),
            checked: serde_json::json!({}),
            checks: serde_json::json!([]),
            scope: None,
        };
        tracker
            .hand_off(claim.unit.id, claim.attempt, &hand_off, now)
            .unwrap();
        let landing = tracker.take(now, None, &LanderTakes::Every).unwrap();
        taken.set(landing.unwrap().candidate.id).unwrap();
        let shown = tree.to_str().unwrap();
        support::git(
            &harness.root,
            &["worktree", "add", "-q", "--detach", shown, &commit],
        );
    });
    assert!(
        tree.is_dir(),
        "read the units again under the trees lock before removing a tree: {tidied:?}"
    );
    assert_eq!(tidied.removed, [leftover]);
    let mut store = harness.store();
    let candidate = *taken.get().unwrap();
    Tracker::new(&mut store)
        .land(claim.unit.id, candidate, &commit, harness.clock.now())
        .unwrap();
    let tidied = lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert_eq!(
        tidied.removed,
        [tree],
        "a lander that died after its landing was over leaves its tree to tidy"
    );
}

#[test]
fn tidy_keeps_the_trees_of_units_claimed_and_resumed_after_it_read_the_units() {
    let harness = Harness::new();
    let leftover = a_leftover_with_a_job_to_stop(&harness);
    let waiting = harness.claim("waits");
    let resumed_tree = workspace_of(&harness, &waiting);
    let handed_back = harness.claim("handed back");
    let now = harness.clock.now();
    let over_at_once = tracker::WaitInput {
        on: vec![tracker::On::Time(now)],
        wake_on_stalled: false,
        give_up_after: None,
    };
    harness
        .sql()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 9, ?3, ?4, ?5)",
            rusqlite::params![
                waiting.unit.id.0,
                waiting.attempt,
                tracker::WAIT_STEP,
                serde_json::to_string(&over_at_once).unwrap(),
                now.as_millisecond()
            ],
        )
        .unwrap();
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    tracker
        .suspend(waiting.unit.id, waiting.attempt, "waits", now)
        .unwrap();
    tracker
        .release(handed_back.unit.id, handed_back.attempt, "", now)
        .unwrap();
    add(&harness, "new", "unit");
    let claimed_trees = std::cell::RefCell::new(Vec::new());
    let tidied = support::tidy_with_a_job_to_stop_while(&harness, || {
        let resumed = Tracker::new(&mut harness.store())
            .resume("lane", support::TTL, now)
            .unwrap();
        assert!(
            matches!(&resumed, tracker::Resume::Resumed(claim) if claim.unit.id == waiting.unit.id),
            "{resumed:?}"
        );
        for attempt in [2, 1] {
            let claim = harness.claim_next("lane");
            assert_eq!(claim.attempt, attempt);
            claimed_trees
                .borrow_mut()
                .push(workspace_of(&harness, &claim));
        }
    });
    assert_eq!(tidied.removed, [leftover]);
    for tree in claimed_trees.into_inner().iter().chain([&resumed_tree]) {
        assert!(tree.is_dir(), "{}", tree.display());
    }
}

#[test]
fn an_attempt_after_one_that_recorded_no_session_is_still_told_how_it_ended() {
    let harness = Harness::new();
    let first = harness.claim("a");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    assert_eq!(
        Cx::new(&mut setup, &first).previous_attempt().unwrap(),
        None
    );
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
    let second = harness.claim_next("lane");
    let told = Cx::new(&mut setup, &second)
        .previous_attempt()
        .unwrap()
        .expect("attempt 1 lapsed");
    assert_eq!((told.attempt, told.said), (1, "no_session"));
    let ended: Vec<_> = told.ended.iter().map(|ended| ended.event).collect();
    assert_eq!(ended, [Event::Expire]);
}

fn hand_back_once(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    write_and_land(cx, unit)
}

#[test]
fn the_previous_attempt_is_the_newest_record_this_build_reads() {
    let harness = Harness::new();
    add(&harness, "a", "unit");
    harness.plan(SessionPlan::says(
        lane::Submitted::HandsBack,
        "ran out of road",
    ));
    let mut store = harness.store();
    let first = lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("unit", hand_back_once),
        Mode::Once,
    )
    .unwrap();
    assert!(
        matches!(first[0].ended, Ok(Outcome::HandedBack { .. })),
        "{first:?}"
    );
    let second = harness.claim_next("lane");
    let unread_from = |build: &os::Build| {
        let sql = harness.sql();
        sql.execute("DELETE FROM effect WHERE attempt = 2", [])
            .unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build) VALUES (1, 2, 0, 'session', '{}', 0, ?1)",
            [build.hex()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = '{\"in a shape\": \"this build does not read\"}', ended_at = 0 WHERE attempt = 2",
            [],
        )
        .unwrap();
    };
    Tracker::new(&mut store)
        .release(second.unit.id, second.attempt, "", harness.clock.now())
        .unwrap();
    let third = harness.claim_next("lane");
    unread_from(&support::next_build());
    let told = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &third).previous_attempt().unwrap()
    };
    let told = told.expect("attempt 1's record, past attempt 2's unread one");
    assert_eq!(
        (told.attempt, told.said, told.text.as_str()),
        (1, "hands_back", "ran out of road")
    );
    unread_from(&support::first_build());
    let mut setup = harness.setup(&mut store, &harness.worker);
    let refused = Cx::new(&mut setup, &third).previous_attempt();
    assert!(
        matches!(
            refused,
            Err(Stop::Broken(Error::Corrupt {
                column: "result",
                ..
            }))
        ),
        "{refused:?}"
    );
}

#[test]
fn a_session_server_refuses_a_step_another_build_began_that_it_would_read_without_a_field() {
    let harness = Harness::new();
    add(&harness, "a", "unit");
    let claim = harness.claim_next("lane");
    let asked = serde_json::json!({
        "prompt": "fix it",
        "time_limit": "PT10M",
        "memory_max": null,
        "may_run": [{"name": "tests", "command": ["cargo", "test"], "time_limit": "PT5M", "memory_max": null, "fenced_by_a_newer_build": true}],
    });
    let begun_by = |build: &os::Build, input: &serde_json::Value| {
        let sql = harness.sql();
        sql.execute("DELETE FROM effect", []).unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build) VALUES (1, 1, 0, 'session', ?1, 0, ?2)",
            rusqlite::params![input.to_string(), build.hex()],
        )
        .unwrap();
        sql.query_row("SELECT id FROM effect", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let scope = |store: &store::Store, effect| {
        lane::session_scope(store, &harness.state_dir, claim.unit.id, 1, effect)
    };
    let store = harness.store();
    let effect = begun_by(&support::next_build(), &asked);
    assert!(
        scope(&store, effect).is_ok(),
        "a store told no build reads as before"
    );
    store.tell_build(&support::first_build()).unwrap();
    let refused = scope(&store, effect).unwrap_err();
    assert!(
        matches!(&refused, Error::StepFromAnotherBuild { why, .. } if why == "would read it without may_run[0].fenced_by_a_newer_build"),
        "{refused}"
    );
    assert!(
        refused.to_string().contains("End this session"),
        "{refused}"
    );
    let effect = begun_by(&support::first_build(), &asked);
    assert!(
        scope(&store, effect).is_ok(),
        "this build's own row is read as it reads it"
    );
    let effect = begun_by(
        &support::next_build(),
        &serde_json::json!({"asks": "otherwise"}),
    );
    let refused = scope(&store, effect).unwrap_err();
    assert!(
        matches!(&refused, Error::StepFromAnotherBuild { why, .. } if why.starts_with("cannot read it")),
        "{refused}"
    );
    let effect = begun_by(
        &support::first_build(),
        &serde_json::json!({"asks": "otherwise"}),
    );
    assert!(matches!(scope(&store, effect), Err(Error::Corrupt { .. })));
}

#[test]
fn keep_the_work_of_a_lapsed_attempt_that_detached_head() {
    let harness = Harness::new();
    add(&harness, "a", "unit");
    let mut store = harness.store();
    let lapsed = harness.claim_next("lane");
    let mut setup = harness.setup(&mut store, &harness.worker);
    let tree = Cx::new(&mut setup, &lapsed).workspace().unwrap().path;
    support::git(&tree, &["switch", "--detach"]);
    std::fs::write(tree.join("half.txt"), "half").unwrap();
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
    let tidied = lane::tidy(&mut setup).unwrap();
    assert!(
        tidied.removed.is_empty(),
        "keep the tree until the unit's branch holds its work: {tidied:?}"
    );
    assert_eq!(
        std::fs::read_to_string(tree.join("half.txt")).unwrap(),
        "half"
    );
    assert!(support::git(&tree, &["status", "--porcelain"]).contains("half.txt"));
}

#[test]
fn remove_a_clean_detached_tree_only_if_its_tip_is_kept() {
    for unique in [false, true] {
        let harness = Harness::new();
        add(&harness, "a", "unit");
        let mut store = harness.store();
        let lapsed = harness.claim_next("lane");
        let mut setup = harness.setup(&mut store, &harness.worker);
        let tree = Cx::new(&mut setup, &lapsed)
            .workspace_at_tip()
            .unwrap()
            .path;
        if unique {
            support::git(&tree, &["commit", "--allow-empty", "-m", "kept"]);
        }
        harness.clock.advance(SignedDuration::from_mins(31));
        harness.expire();
        lane::tidy(&mut setup).unwrap();
        assert_eq!(
            tree.exists(),
            unique,
            "remove a detached tree only when its commit is safe"
        );
    }
}

#[test]
fn keep_a_detached_tree_when_the_session_hands_back_its_work() {
    let harness = Harness::new();
    add(&harness, "a", "unit");
    harness.plan(SessionPlan {
        git_first: vec![vec!["switch".into(), "--detach".into()]],
        writes: vec![("draft".into(), "half".into())],
        ..SessionPlan::says(lane::Submitted::HandsBack, "ran out of road")
    });
    let settled = work(&harness, Mode::Once);
    let tree = lane::work_tree(&harness.state_dir, settled[0].unit, 1);
    assert_eq!(
        std::fs::read_to_string(tree.join("draft")).expect("keep detached edits on handback"),
        "half"
    );
}
