#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use jobs::Jobs;
use lane::{
    Build, CHECK_PAUSE_STEP, Check, Clock, Cx, DEFAULT_CHECKS_RUN_AGAIN, Keeps, Keyed, Mode,
    Outcome, Programs, RunCheck, STOPPED_AT_STOP_TIME, Said, Settled, Stop, Verdict,
};
use machines::Machine;
use machines::unit::State;
use os::{How, Observed, StartError};
use store::Store;
use support::crash_points::{
    at_no_point_and_then_every_point_in, interrupted, remember_what_is_in,
};
use support::{
    CRASH, Harness, SessionPlan, captured, check, effects, ended, exited, fix_and_gate_with,
    outcome_of_land, quiet_crashes, run_check, starts_of,
};
use tracker::{Tracker, Unit, UnitId};

fn store_at(db: &Path) -> Store {
    Store::open(db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap()
}

const SUITE: &str = "suite";
const COULD_NOT_RUN: i32 = 75;
const POLL: SignedDuration = SignedDuration::from_secs(20);

fn fix_and_land_on_the_suite(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate_with(cx, unit, &[check("suite", SUITE)])? {
        Ok((workspace, checked)) => Ok(outcome_of_land(cx.land(&workspace, checked, &[])?)),
        Err(outcome) => Ok(outcome),
    }
}

fn world(exits: &'static [i32]) -> Harness {
    world_of(move |run| vec![exited(exits[run.min(exits.len() - 1)])])
}

fn world_of(nth_run: impl Fn(usize) -> Vec<Observed> + Send + Sync + 'static) -> Harness {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add("fix the greeting", "Fix it.", "unit", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let runs = Arc::new(Mutex::new(0));
    remember_what_is_in(&runs);
    harness.check_does(SUITE, move |_| {
        let mut runs = runs.lock().unwrap();
        *runs += 1;
        nth_run(*runs - 1)
    });
    harness
}

fn works_on(harness: &Harness, clock: &dyn Clock, runs_again: u32, mode: Mode) -> Vec<Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings.checks_run_again = runs_again;
    setup.settings.poll = POLL;
    lane::work(
        &mut setup,
        &Programs::new().with("unit", fix_and_land_on_the_suite),
        mode,
    )
    .unwrap()
}

fn works_once(harness: &Harness, runs_again: u32) -> Settled {
    works_on(harness, &*harness.clock, runs_again, Mode::Once)
        .pop()
        .unwrap()
}

fn why_not_landed(settled: &Settled) -> &str {
    let Ok(Outcome::Cant { why }) = &settled.ended else {
        panic!("{settled:?}");
    };
    why
}

fn pauses(harness: &Harness) -> usize {
    effects(harness)
        .iter()
        .filter(|(_, _, kind, _)| kind == CHECK_PAUSE_STEP)
        .count()
}

fn pauses_between_tries(harness: &Harness) -> Vec<i64> {
    let ran: Vec<(i64, i64)> = harness
        .sql()
        .prepare("SELECT started_at, ended_at FROM effect WHERE kind = 'check' ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    ran.windows(2)
        .map(|pair| SignedDuration::from_millis(pair[1].0 - pair[0].1).as_mins())
        .collect()
}

fn assert_landed_in_one_attempt_with_one_session(harness: &Harness) {
    let unit = Tracker::new(&mut harness.store())
        .show(UnitId(1))
        .unwrap()
        .0;
    assert_eq!((unit.state, unit.attempt), (State::Done, 1));
    assert_eq!(starts_of(harness, "claude").len(), 1);
}

#[test]
fn a_check_that_could_not_run_twice_and_then_passes_lands_in_one_attempt_with_one_session() {
    let harness = world(&[COULD_NOT_RUN, COULD_NOT_RUN, 0]);
    let (settled, capture) = captured(|| works_once(&harness, DEFAULT_CHECKS_RUN_AGAIN));
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_landed_in_one_attempt_with_one_session(&harness);
    assert_eq!(starts_of(&harness, SUITE).len(), 3);
    assert_eq!(pauses(&harness), 2);
    let tries: Vec<String> = capture
        .named("check.runs_again")
        .into_iter()
        .map(|fields| fields["tries"].clone())
        .collect();
    assert_eq!(tries, ["1", "2"]);
}

#[test]
fn a_killed_check_is_run_again_in_the_same_attempt() {
    let harness = world_of(|run| match run {
        0 => vec![ended(How::Signaled { signal: 9 })],
        _ => vec![exited(0)],
    });
    works_once(&harness, DEFAULT_CHECKS_RUN_AGAIN);
    assert_landed_in_one_attempt_with_one_session(&harness);
    assert_eq!(pauses_between_tries(&harness), [1]);
}

#[test]
fn a_check_whose_start_was_refused_is_run_again_in_the_same_attempt() {
    let harness = world(&[0]);
    let refused = AtomicUsize::new(0);
    harness.os.refuse_start(move |spec| {
        let refuses = spec.command == [SUITE] && refused.fetch_add(1, Ordering::SeqCst) == 0;
        refuses.then(|| StartError::Refused {
            runner: os::SERVICE_MANAGER,
            name: spec.name.clone(),
            message: String::from("the service manager is away"),
        })
    });
    works_once(&harness, DEFAULT_CHECKS_RUN_AGAIN);
    assert_landed_in_one_attempt_with_one_session(&harness);
    assert_eq!(pauses_between_tries(&harness), [1]);
}

#[test]
fn a_check_that_never_can_run_gives_no_verdict_after_the_set_tries_and_names_them() {
    for (runs_again, paused, why) in [
        (0, vec![], "could not run: exit 75"),
        (
            1,
            vec![1],
            "no verdict in 2 tries on the same commit, the first and 1 more; the last: could not run: exit 75",
        ),
        (
            3,
            vec![1, 2, 4],
            "no verdict in 4 tries on the same commit, the first and 3 more; the last: could not run: exit 75",
        ),
    ] {
        let harness = world(&[COULD_NOT_RUN]);
        let settled = works_once(&harness, runs_again);
        assert_eq!(why_not_landed(&settled), why);
        assert_eq!(starts_of(&harness, SUITE).len(), paused.len() + 1);
        assert_eq!(pauses_between_tries(&harness), paused);
    }
}

#[test]
fn the_reason_names_the_last_cause_and_not_the_first() {
    let harness = world(&[COULD_NOT_RUN, 127]);
    let settled = works_once(&harness, 1);
    let why = why_not_landed(&settled);
    assert!(why.ends_with("the last: could not run: exit 127"), "{why}");
}

#[test]
fn a_failed_check_is_never_run_again() {
    for (exits, runs) in [(&[1][..], 1), (&[COULD_NOT_RUN, 1][..], 2)] {
        let harness = world(exits);
        let settled = works_once(&harness, DEFAULT_CHECKS_RUN_AGAIN);
        assert!(
            matches!(settled.ended, Ok(Outcome::HandedBack { .. })),
            "{settled:?}"
        );
        assert_eq!(starts_of(&harness, SUITE).len(), runs);
        assert_eq!(pauses(&harness), runs - 1);
    }
}

fn keeps_running() -> Vec<Observed> {
    vec![Observed::Running {
        pid: 7,
        memory_in_use: None,
    }]
}

fn stops_what_runs(harness: &Harness, program: &'static str, actor: &'static str) {
    harness.os.on_stop(|_| Some(Observed::Absent));
    let (db, os) = (harness.db.clone(), harness.os.clone());
    let note = STOPPED_AT_STOP_TIME;
    harness.clock.on_sleep(move |now| {
        let mut store = store_at(&db);
        let mut jobs = Jobs::new(&mut store, &*os);
        for job in jobs.list(None).unwrap() {
            if job.spec.command == [program] && !job.state.is_final() {
                jobs.stop(job.id, actor, note, now).unwrap();
            }
        }
    });
}

#[test]
fn a_check_that_was_stopped_is_not_run_again() {
    for actor in [lane::KEEPER_ACTOR, "owner"] {
        let harness = world_of(|_| keeps_running());
        stops_what_runs(&harness, SUITE, actor);
        let settled = works_once(&harness, DEFAULT_CHECKS_RUN_AGAIN);
        assert_eq!(why_not_landed(&settled), "stopped", "{actor}");
        assert_eq!(starts_of(&harness, SUITE).len(), 1, "{actor}");
        assert_eq!(pauses(&harness), 0, "{actor}");
    }
}

#[test]
fn a_check_stopped_on_a_later_try_is_not_run_again_and_the_tries_are_named() {
    let harness = world_of(|run| match run {
        0 => vec![exited(COULD_NOT_RUN)],
        _ => keeps_running(),
    });
    stops_what_runs(&harness, SUITE, "owner");
    let settled = works_once(&harness, DEFAULT_CHECKS_RUN_AGAIN);
    assert_eq!(
        why_not_landed(&settled),
        "no verdict in 2 tries on the same commit, the first and 1 more; the last: stopped"
    );
    assert_eq!(starts_of(&harness, SUITE).len(), 2);
}

const MAKE: &str = "make-out";
const USE: &str = "use-out";

fn uses_a_build() -> RunCheck {
    let build = Build {
        name: String::from("out"),
        command: vec![String::from(MAKE)],
        keyed: Keyed::reads(["greeting.txt"]).unwrap(),
        keeps: Keeps::new(["out/**"]).unwrap(),
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    };
    RunCheck {
        keyed: Some(
            Keyed::reads(["greeting.txt"])
                .unwrap()
                .uses(vec![build])
                .unwrap(),
        ),
        ..run_check("uses out", USE)
    }
}

fn verdict_with_a_build(harness: &Harness) -> Verdict {
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.checks_run_again = DEFAULT_CHECKS_RUN_AGAIN;
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix it")).unwrap()
    else {
        panic!("not done");
    };
    cx.check(&workspace, &candidate, &[Check::Run(uses_a_build())])
        .unwrap()
}

#[test]
fn a_build_a_check_uses_is_made_again_with_it_unless_it_was_stopped() {
    let harness = world(&[0]);
    let made = AtomicUsize::new(0);
    harness.check_does(MAKE, move |spec| {
        std::fs::create_dir_all(spec.dir.join("out")).unwrap();
        std::fs::write(spec.dir.join("out").join("lib.a"), "built").unwrap();
        match made.fetch_add(1, Ordering::SeqCst) {
            0 => vec![exited(COULD_NOT_RUN)],
            _ => vec![exited(0)],
        }
    });
    harness.check_ends(USE, vec![exited(0)]);
    let verdict = verdict_with_a_build(&harness);
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(starts_of(&harness, MAKE).len(), 2);
    assert_eq!(starts_of(&harness, USE).len(), 1);

    let harness = world(&[0]);
    harness.check_ends(MAKE, keeps_running());
    stops_what_runs(&harness, MAKE, "owner");
    let verdict = verdict_with_a_build(&harness);
    let Verdict::NoVerdict { why, .. } = verdict else {
        panic!("{verdict:?}");
    };
    assert_eq!(why, "the build out it uses gave no verdict: stopped");
    assert_eq!(starts_of(&harness, MAKE).len(), 1);
    assert_eq!(pauses(&harness), 0);
}

fn in_a_pause(db: &Path) -> bool {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM effect WHERE kind = ?1 AND result IS NULL)",
            [CHECK_PAUSE_STEP],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn a_lane_killed_during_the_pause_waits_out_what_is_left_of_it() {
    quiet_crashes();
    let harness = world(&[COULD_NOT_RUN, 0]);
    let db = harness.db.clone();
    let slept = AtomicU32::new(0);
    harness.clock.on_sleep(move |_| {
        if in_a_pause(&db) && slept.fetch_add(1, Ordering::SeqCst) == 1 {
            std::panic::panic_any(CRASH);
        }
    });
    let killed = catch_unwind(AssertUnwindSafe(|| {
        works_once(&harness, DEFAULT_CHECKS_RUN_AGAIN)
    }));
    assert!(killed.is_err());
    harness.clock.clear_on_sleep();
    assert!(in_a_pause(&harness.db));
    works_once(&harness, DEFAULT_CHECKS_RUN_AGAIN);
    assert_landed_in_one_attempt_with_one_session(&harness);
    assert_eq!(starts_of(&harness, SUITE).len(), 2);
    assert_eq!(pauses_between_tries(&harness), [1]);
}

const TRIES: [&str; 4] = ["check 1", "check_pause 1", "check 2", "check 4"];

#[test]
fn a_lane_killed_at_any_moment_goes_on_with_the_remaining_tries_and_runs_none_twice() {
    let points = at_no_point_and_then_every_point_in(
        &TRIES,
        || world(&[COULD_NOT_RUN, COULD_NOT_RUN, COULD_NOT_RUN, 0]),
        |harness, clock| {
            works_on(harness, clock, 3, Mode::UntilEmpty);
        },
        |harness, at| {
            let killed_in = interrupted(harness);
            if at.is_some() {
                works_on(harness, &*harness.clock, 3, Mode::UntilEmpty);
            }
            assert_landed_in_one_attempt_with_one_session(harness);
            let starts = starts_of(harness, SUITE);
            let names: BTreeSet<_> = starts.iter().map(|spec| &spec.name).collect();
            assert_eq!((starts.len(), names.len()), (4, 4), "killed at {at:?}");
            assert_eq!(pauses(harness), 3, "killed at {at:?}");
            killed_in
        },
    );
    for step in [CHECK_PAUSE_STEP, "check"] {
        assert!(points.iter().any(|at| at == step), "no kill in {step}");
    }
}

#[test]
fn an_attempt_called_off_during_the_pause_ends_without_another_try() {
    let harness = world(&[COULD_NOT_RUN]);
    let db = harness.db.clone();
    harness.clock.on_sleep(move |now: Timestamp| {
        if in_a_pause(&db) {
            tracker::Runs::new(&mut store_at(&db))
                .do_not_count_with_cause(
                    UnitId(1),
                    1,
                    STOPPED_AT_STOP_TIME,
                    tracker::Cause::StopTime,
                    now,
                )
                .unwrap();
        }
    });
    let settled = works_once(&harness, DEFAULT_CHECKS_RUN_AGAIN);
    assert!(
        matches!(settled.ended, Err(Stop::CalledOff { .. })),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, SUITE).len(), 1);
}

fn verdict_then_a_note(harness: &Harness, claim: &tracker::Claim, runs_again: u32) -> Verdict {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.checks_run_again = runs_again;
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix it")).unwrap()
    else {
        panic!("not done");
    };
    let verdict = cx
        .check(&workspace, &candidate, &[check("suite", SUITE)])
        .unwrap();
    cx.observe(&workspace, "a note", |_| Ok::<_, String>(1))
        .unwrap();
    verdict
}

#[test]
fn a_journal_written_under_another_setting_replays_as_it_was_written() {
    for (exits, first, then) in [
        (&[COULD_NOT_RUN][..], 0, 3),
        (&[COULD_NOT_RUN, COULD_NOT_RUN, 0][..], 3, 0),
    ] {
        let harness = world(exits);
        let claim = harness.claim_next("lane");
        let written = verdict_then_a_note(&harness, &claim, first);
        let steps = effects(&harness);
        assert_eq!(verdict_then_a_note(&harness, &claim, then), written);
        assert_eq!(effects(&harness), steps);
        assert_eq!(starts_of(&harness, SUITE).len(), exits.len());
    }
}

const ROOMY: os::Disk = os::Disk {
    free: 500 << 30,
    total: 1000 << 30,
};
const FULL: os::Disk = os::Disk {
    free: 1 << 30,
    ..ROOMY
};

#[test]
fn a_check_that_fails_on_a_full_disk_runs_again_once_there_is_room_and_no_session_fixes_it() {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add("fix the greeting", "Fix it.", "unit", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let (runs, reads_since_full) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    let is_full = Arc::new(Mutex::new(false));
    harness.os.on_disk({
        let (reads, is_full) = (reads_since_full.clone(), is_full.clone());
        move || {
            let mut is_full = is_full.lock().unwrap();
            if *is_full && reads.fetch_add(1, Ordering::SeqCst) == 4 {
                *is_full = false;
            }
            Ok(if *is_full { FULL } else { ROOMY })
        }
    });
    harness.check_does(SUITE, {
        let (runs, is_full) = (runs.clone(), is_full.clone());
        move |_| {
            let mut is_full = is_full.lock().unwrap();
            assert!(!*is_full, "the check started on a full disk");
            let first = runs.fetch_add(1, Ordering::SeqCst) == 0;
            *is_full = first;
            vec![exited(i32::from(first))]
        }
    });
    let (settled, capture) = captured(|| works_once(&harness, DEFAULT_CHECKS_RUN_AGAIN));
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_landed_in_one_attempt_with_one_session(&harness);
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    assert!(reads_since_full.load(Ordering::SeqCst) > 4);
    let again = capture.named("check.runs_again");
    assert_eq!(again.len(), 1);
    let why = &again[0]["why"];
    assert!(
        why.starts_with("exit 1") && why.contains("the disk was full"),
        "{why}"
    );
}

#[test]
fn a_check_that_always_fails_on_a_full_disk_gives_no_verdict_and_says_so() {
    let harness = world(&[1]);
    let ended = Arc::new(Mutex::new(false));
    harness.check_does(SUITE, {
        let ended = ended.clone();
        move |_| {
            *ended.lock().unwrap() = true;
            vec![exited(1)]
        }
    });
    harness.os.on_disk(move || {
        let just_ended = std::mem::take(&mut *ended.lock().unwrap());
        Ok(if just_ended { FULL } else { ROOMY })
    });
    let settled = works_once(&harness, 1);
    let why = why_not_landed(&settled);
    assert!(
        why.contains("no verdict in 2 tries") && why.contains("the disk was full"),
        "{why}"
    );
    assert_eq!(starts_of(&harness, SUITE).len(), 2);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}
