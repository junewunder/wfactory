#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;

use jobs::Jobs;
use lane::{
    AFTER_A_LOST_REPAIR, Between, Clock, FIX_HEADING, Mode, Outcome, REPAIR_PAUSE_STEP,
    REPAIRS_ASKED_AGAIN, Settled, Stop,
};
use machines::Machine;
use machines::unit::State;
use os::{How, Observed, StartError, Unreachable};
use pull_requests::{
    EVERY, FAILED_TEST, Lane, add, effects, heads_in, named, opened_with_failing_checks,
    records_pushed_heads, unit,
};
use store::Store;
use support::crash_points::at_no_point_and_then_every_point_in;
use support::fake_gh::FakeGh;
use support::{
    GREETING, Harness, LIMIT_TEXT_ONLY, SessionPlan, ended, ended_by_the_limit, exited, prompt_of,
    starts_of, usage_path,
};
use tracker::{Tracker, UnitId};

fn needs_a_repair() -> (Harness, FakeGh, UnitId) {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let id = add(&harness, "factory");
    opened_with_failing_checks(&harness, &gh, &Lane::new(&harness, &gh));
    (harness, gh, id)
}

fn dies() -> SessionPlan {
    SessionPlan::ends(vec![ended(How::Signaled { signal: 9 })])
}

fn repairs() -> SessionPlan {
    SessionPlan::writes("notes.txt", "fixed")
}

fn works(harness: &Harness, gh: &FakeGh, mode: Mode) -> Settled {
    let programs = harness.dir.path().join("programs");
    std::fs::create_dir(&programs).unwrap();
    std::os::unix::fs::symlink("/bin/sh", programs.join("claude")).unwrap();
    Lane {
        path: Some(programs),
        ..Lane::new(harness, gh)
    }
    .work(mode)
    .remove(0)
}

fn assert_landed_in_the_first_attempt(harness: &Harness, id: UnitId, sessions: usize) {
    let unit = unit(harness, id);
    assert_eq!((unit.state, unit.attempt), (State::Done, 1));
    assert_eq!(starts_of(harness, "claude").len(), sessions);
}

fn first_repairs_fail_to_start(
    harness: &Harness,
    failing: usize,
    error: impl Fn(&os::JobSpec) -> StartError + Send + Sync + 'static,
) {
    let failed = Mutex::new(0);
    harness.os.refuse_start(move |spec| {
        let mut failed = failed.lock().unwrap();
        let fails = spec.command[0] == "claude" && *failed < failing;
        *failed += usize::from(fails);
        fails.then(|| error(spec))
    });
}

fn refused(spec: &os::JobSpec) -> StartError {
    StartError::Refused {
        runner: os::SERVICE_MANAGER,
        name: spec.name.clone(),
        message: String::from("the service manager is away"),
    }
}

fn unanswered(_: &os::JobSpec) -> StartError {
    StartError::Unreachable(Unreachable {
        runner: os::SERVICE_MANAGER,
        why: String::from("systemd-run gave no answer within 16s"),
    })
}

#[test]
fn a_repair_whose_start_fails_once_and_then_works_lands_in_the_same_attempt() {
    for error in [refused, unanswered] {
        let (harness, gh, id) = needs_a_repair();
        first_repairs_fail_to_start(&harness, 1, error);
        harness.plan(repairs());
        works(&harness, &gh, Mode::UntilEmpty);
        let unit = unit(&harness, id);
        assert_eq!((unit.state, unit.attempt), (State::Done, 1));
        assert_eq!(effects(&harness, REPAIR_PAUSE_STEP), 1);
    }
}

#[test]
fn a_repair_the_service_manager_never_started_is_asked_for_again_in_the_same_attempt() {
    let (harness, gh, id) = needs_a_repair();
    harness.plan(SessionPlan::ends(vec![Observed::NotStarted]));
    harness.plan(repairs());
    works(&harness, &gh, Mode::UntilEmpty);
    assert_landed_in_the_first_attempt(&harness, id, 3);
}

#[test]
fn a_repair_killed_halfway_leaves_its_files_to_the_next_which_is_told_of_them() {
    let (harness, gh, id) = needs_a_repair();
    harness.plan(SessionPlan {
        writes: vec![(String::from("draft.txt"), String::from("half a fix"))],
        ..dies()
    });
    harness.plan(SessionPlan {
        copies: vec![(String::from("draft.txt"), String::from("seen.txt"))],
        ..repairs()
    });
    works(&harness, &gh, Mode::UntilEmpty);
    assert_landed_in_the_first_attempt(&harness, id, 3);
    assert_eq!(support::remote_file(&harness, "seen.txt"), "half a fix");
    let prompts: Vec<String> = starts_of(&harness, "claude")
        .iter()
        .map(prompt_of)
        .collect();
    let told: Vec<bool> = prompts
        .iter()
        .map(|prompt| prompt.contains(AFTER_A_LOST_REPAIR))
        .collect();
    assert_eq!(told, [false, false, true]);
    assert!(prompts[2].contains(FIX_HEADING), "{}", prompts[2]);
    assert!(prompts[2].contains("signal 9"), "{}", prompts[2]);
}

#[test]
fn a_conflict_whose_first_repair_was_killed_is_resolved_from_the_committed_merge() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let id = add(&harness, "owner");
    let lane = Lane::new(&harness, &gh);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    harness.plan(dies());
    harness.plan(SessionPlan {
        git_first: vec![
            ["rev-parse", "--verify", "HEAD^2"]
                .map(String::from)
                .to_vec(),
            ["grep", "-q", "<<<<<<<", "HEAD", "--", GREETING]
                .map(String::from)
                .to_vec(),
        ],
        ..SessionPlan::done("hello, world")
    });
    harness.clock.advance(EVERY);
    lane.work(Mode::UntilEmpty);
    assert_eq!(unit(&harness, id).attempt, 1);
    assert_eq!(starts_of(&harness, "claude").len(), 3);
    let head = gh.head_of(1);
    support::git(
        &harness.origin,
        &["merge-base", "--is-ancestor", "main", &head],
    );
    assert_eq!(
        support::git(&harness.origin, &["show", &format!("{head}:{GREETING}")]),
        "hello, world"
    );
}

#[test]
fn repairs_lost_in_every_try_hand_the_attempt_back_with_how_each_was() {
    let (harness, gh, id) = needs_a_repair();
    for code in 3..=5 {
        harness.plan(SessionPlan::ends(vec![exited(code)]));
    }
    let settled = works(&harness, &gh, Mode::Once);
    let Ok(Outcome::HandedBack { why }) = &settled.ended else {
        panic!("{settled:?}");
    };
    for lost in [
        "was lost: in each of 3 tries",
        "try 1: exit code 3",
        "try 2: exit code 4",
        "try 3: exit code 5",
    ] {
        assert!(why.contains(lost), "{lost}: {why}");
    }
    assert_eq!(starts_of(&harness, "claude").len(), 4);
    let moves = Tracker::new(&mut harness.store()).show(id).unwrap().1;
    assert_eq!(moves.last().unwrap().cause, named("repair lost"));
    assert_eq!(
        effects(&harness, REPAIR_PAUSE_STEP),
        i64::try_from(REPAIRS_ASKED_AGAIN).unwrap()
    );
    assert_eq!(tracker::counted_attempts(&harness.sql(), id, 1).unwrap(), 1);
}

#[test]
fn repairs_the_service_manager_never_starts_cost_no_attempt_and_say_how_each_was_lost() {
    let (harness, gh, id) = needs_a_repair();
    harness.plan(SessionPlan::ends(vec![exited(3)]));
    for _ in 0..REPAIRS_ASKED_AGAIN {
        harness.plan(SessionPlan::ends(vec![Observed::NotStarted]));
    }
    let settled = works(&harness, &gh, Mode::Once);
    let Err(Stop::CalledOff { why }) = &settled.ended else {
        panic!("{settled:?}");
    };
    for lost in [
        "try 1: exit code 3",
        "try 2: lost: launch_timed_out",
        "try 3: the service manager did not start",
    ] {
        assert!(why.contains(lost), "{lost}: {why}");
    }
    assert_eq!(tracker::counted_attempts(&harness.sql(), id, 1).unwrap(), 0);
}

#[test]
fn a_repair_that_ended_well_and_said_nothing_is_not_asked_for_again() {
    let (harness, gh, _) = needs_a_repair();
    harness.plan(SessionPlan::ends(vec![exited(0)]));
    let settled = works(&harness, &gh, Mode::Once);
    assert!(
        matches!(&settled.ended, Ok(Outcome::HandedBack { why }) if why.ends_with("ended silent")),
        "{settled:?}"
    );
    assert_eq!(effects(&harness, REPAIR_PAUSE_STEP), 0);
}

fn stops_the_running_session(harness: &Harness) {
    harness.os.on_stop(|_| Some(Observed::Absent));
    let (db, os) = (harness.db.clone(), harness.os.clone());
    harness.clock.on_sleep(move |now| {
        let mut store = store_at(&db);
        let mut jobs = Jobs::new(&mut store, &*os);
        for job in jobs.list(None).unwrap() {
            if job.spec.command[0] == "claude" && !job.state.is_final() {
                jobs.stop(job.id, "owner", "not this one", now).unwrap();
            }
        }
    });
}

fn store_at(db: &Path) -> Store {
    Store::open(db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap()
}

#[test]
fn a_repair_someone_stopped_is_not_asked_for_again() {
    let (harness, gh, _) = needs_a_repair();
    harness.plan(SessionPlan::ends(vec![Observed::Running {
        pid: 7,
        memory_in_use: None,
    }]));
    stops_the_running_session(&harness);
    let settled = works(&harness, &gh, Mode::Once);
    assert!(
        matches!(&settled.ended, Ok(Outcome::HandedBack { why }) if why.ends_with("was lost: stopped")),
        "{settled:?}"
    );
    assert_eq!(effects(&harness, REPAIR_PAUSE_STEP), 0);
    assert_eq!(starts_of(&harness, "claude").len(), 2);
}

#[test]
fn a_repair_refused_for_a_usage_limit_waits_for_the_plan_and_uses_up_no_try() {
    let (harness, gh, id) = needs_a_repair();
    let usage = usage_path(&harness);
    let lane = Lane {
        usage_file: Some(usage.clone()),
        ..Lane::new(&harness, &gh)
    };
    harness.plan(ended_by_the_limit("half a fix", LIMIT_TEXT_ONLY));
    let settled = lane.work(Mode::Once).pop().unwrap();
    assert!(
        matches!(&settled.ended, Err(Stop::CalledOff { why }) if why.starts_with(lane::USAGE_LIMIT_ENDED)),
        "{settled:?}"
    );
    assert_eq!(effects(&harness, REPAIR_PAUSE_STEP), 0);
    assert_eq!(tracker::counted_attempts(&harness.sql(), id, 1).unwrap(), 0);
    let resumes = lane::read_usage(&usage).limit_hit.unwrap().at + lane::LIMIT_WAIT;
    assert!(lane.work(Mode::Once).is_empty(), "the lane waits");
    harness
        .clock
        .advance(resumes.duration_since(harness.clock.now()) + EVERY);
    opened_with_failing_checks(&harness, &gh, &lane);
    for _ in 0..REPAIRS_ASKED_AGAIN {
        harness.plan(dies());
    }
    harness.plan(repairs());
    lane.work(Mode::UntilEmpty);
    let unit = unit(&harness, id);
    assert_eq!((unit.state, unit.attempt), (State::Done, 2));
    assert_eq!(starts_of(&harness, "claude").len(), 6);
}

#[test]
fn lost_repairs_use_up_none_of_the_pull_requests_rounds() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let id = add(&harness, "factory");
    std::fs::write(gh.state.join("checks"), FAILED_TEST).unwrap();
    std::fs::write(gh.state.join("log"), "still shy\n").unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    for round in 1..=3 {
        for _ in 0..REPAIRS_ASKED_AGAIN {
            harness.plan(dies());
        }
        harness.plan(SessionPlan::writes("notes.txt", &format!("fix {round}")));
    }
    let settled = Lane::new(&harness, &gh).work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("still needs fixing after 3 rounds"), "{why}");
    assert_eq!(unit(&harness, id).attempt, 1);
    assert_eq!(
        starts_of(&harness, "claude").len(),
        1 + 3 * (REPAIRS_ASKED_AGAIN + 1)
    );
    assert_eq!(
        support::git(
            &gh.origin,
            &["show", &format!("{}:notes.txt", gh.branch_of(1))]
        ),
        "fix 3"
    );
}

const TRIES: [&str; 5] = [
    "session 2",
    "repair_pause 1",
    "session 3",
    "repair_pause 2",
    "session 4",
];

#[test]
fn a_lane_killed_at_any_moment_between_tries_starts_no_extra_session() {
    let killed = at_no_point_and_then_every_point_in(
        &TRIES,
        || {
            let (harness, gh, id) = needs_a_repair();
            let pushed = records_pushed_heads(&harness, &gh);
            harness.plan(dies());
            harness.plan(dies());
            harness.plan(repairs());
            (harness, gh, id, pushed)
        },
        |(harness, gh, ..), clock| {
            Lane::new(harness, gh)
                .work_with(Mode::UntilEmpty, clock, &|_| Between::NothingDue)
                .unwrap();
        },
        |(harness, gh, id, pushed), at| {
            if at.is_some() {
                Lane::new(harness, gh).work(Mode::UntilEmpty);
            }
            assert_landed_in_the_first_attempt(harness, *id, 4);
            let names: BTreeSet<_> = starts_of(harness, "claude")
                .into_iter()
                .map(|spec| spec.name)
                .collect();
            assert_eq!(names.len(), 4, "killed at clock call {at:?}");
            assert_eq!(
                effects(harness, REPAIR_PAUSE_STEP),
                2,
                "killed at clock call {at:?}"
            );
            assert_eq!(heads_in(pushed).len(), 1, "killed at clock call {at:?}");
        },
    );
    assert!(killed.len() > 5, "{}", killed.len());
}
