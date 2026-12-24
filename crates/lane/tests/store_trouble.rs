#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;

use jiff::SignedDuration;
use lane::{Clock, Cx, Mode, Outcome, Programs, Settled, Stop, Submitted};
use machines::unit::{Event, State};
use store::Store;
use support::{GREETING, Harness, SessionPlan, TTL, effects, exited, fix_and_land, git, starts_of};
use tracker::{Tracker, Unit, UnitId};

const LOCKED: &str = "database is locked";

fn a_busy_store() -> rusqlite::Error {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("held.db");
    let mut holder = rusqlite::Connection::open(&path).unwrap();
    let _held = holder
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let mut waiter = rusqlite::Connection::open(&path).unwrap();
    waiter.busy_handler(None::<fn(i32) -> bool>).unwrap();
    waiter
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .err()
        .unwrap()
}

fn locked_the_first_three_times(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    if cx.attempt() <= 3 {
        return Err(Stop::Broken(lane::Error::Tracker(tracker::Error::from(
            store::Error::Sqlite(a_busy_store()),
        ))));
    }
    Ok(Outcome::Finished {
        note: String::from("done"),
    })
}

fn add(harness: &Harness) -> UnitId {
    Tracker::new(&mut harness.store())
        .add(
            "draft",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap()
}

#[test]
fn a_busy_store_found_under_any_wrapping_is_the_stores_own_trouble_and_other_errors_are_not() {
    let busy = a_busy_store();
    assert_eq!(
        busy.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy)
    );
    assert!(busy.to_string().contains(LOCKED), "{busy}");
    let wrapped = lane::Error::Tracker(tracker::Error::from(store::Error::Sqlite(busy)));
    assert!(wrapped.is_the_stores_own_trouble(), "{wrapped:?}");
    assert!(lane::Error::Sqlite(a_busy_store()).is_the_stores_own_trouble());
    let corrupt = serde_json::from_str::<u8>("x").unwrap_err();
    assert!(!lane::Error::Json(corrupt).is_the_stores_own_trouble());
}

#[test]
fn attempts_the_store_ended_are_released_without_counting_so_the_unit_is_not_made_stuck() {
    let harness = Harness::new();
    let unit = add(&harness);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_attempts = 3;
    let programs = Programs::new().with("unit", locked_the_first_three_times);
    let mut settled = Vec::new();
    for _ in 0..4 {
        settled.extend(lane::work(&mut setup, &programs, Mode::Once).unwrap());
    }
    drop(store);
    assert_eq!(settled.len(), 4, "{settled:?}");
    for released in &settled[..3] {
        assert!(
            matches!(&released.ended, Err(Stop::Broken(error)) if error.to_string().contains(LOCKED)),
            "{released:?}"
        );
    }
    let (found, transitions) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(
        transitions
            .iter()
            .find(|t| t.event == Event::Release)
            .unwrap()
            .cause,
        tracker::Cause::StoreLock
    );
    assert_eq!((found.state, found.attempt), (State::Done, 4));
    let store = harness.store();
    assert_eq!(
        tracker::counted_attempts(store.sql().unwrap(), unit, 4).unwrap(),
        1
    );
    let why = tracker::not_counted(store.sql().unwrap(), unit, 1)
        .unwrap()
        .unwrap();
    assert!(why.contains(LOCKED), "{why}");
}

#[test]
fn a_programs_note_cannot_diagnose_a_store_lock() {
    let harness = Harness::new();
    let unit = add(&harness);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let programs = Programs::new().with("unit", |_, _| {
        Ok(Outcome::HandedBack { why: LOCKED.into() })
    });
    lane::work(&mut setup, &programs, Mode::Once).unwrap();
    let transitions = Tracker::new(&mut store).show(unit).unwrap().1;
    let last = transitions.last().unwrap();
    assert_eq!(last.note, LOCKED);
    assert_eq!(last.cause, tracker::Cause::Unclassified);
    assert_eq!(
        store
            .transitions("unit", unit.0)
            .unwrap()
            .last()
            .unwrap()
            .detail["cause"],
        "unclassified"
    );
}

#[test]
fn the_last_attempts_full_disk_is_why_the_unit_is_stuck() {
    let harness = Harness::new();
    let unit = add(&harness);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_attempts = 1;
    let programs = Programs::new().with("unit", |_, _| {
        Err(Stop::Broken(
            lane::ToolError::Failed {
                program: "git".into(),
                args: "fetch".into(),
                dir: ".".into(),
                code: "128".into(),
                stderr: "fatal: write error: No space left on device".into(),
            }
            .into(),
        ))
    });
    lane::work(&mut setup, &programs, Mode::Once).unwrap();
    let transitions = Tracker::new(&mut store).show(unit).unwrap().1;
    assert_eq!(transitions.last().unwrap().cause, tracker::Cause::Disk);
    let stuck = tracker::stuck_units(store.sql().unwrap()).unwrap();
    assert_eq!(stuck[0].cause, tracker::Cause::Disk);
}

fn causes_of(harness: &Harness, unit: UnitId) -> Vec<tracker::Cause> {
    Tracker::new(&mut harness.store())
        .show(unit)
        .unwrap()
        .1
        .into_iter()
        .filter(|moved| matches!(moved.event, Event::Release | Event::Escalate))
        .map(|moved| moved.cause)
        .collect()
}

fn works(harness: &Harness, program: lane::Program, attempts: u32) -> UnitId {
    let unit = add(harness);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let programs = Programs::new().with("unit", program);
    for _ in 0..attempts {
        lane::work(&mut setup, &programs, Mode::Once).unwrap();
    }
    unit
}

#[test]
fn a_cause_a_program_named_gives_way_to_the_stores_and_is_gone_at_the_next_attempt() {
    let harness = Harness::new();
    let unit = works(
        &harness,
        |cx, _| {
            if cx.attempt() == 1 {
                cx.name_cause("gate failed");
                return Err(Stop::Broken(lane::Error::Sqlite(a_busy_store())));
            }
            Ok(Outcome::Cant {
                why: String::from("no way on"),
            })
        },
        2,
    );
    assert_eq!(
        causes_of(&harness, unit),
        [tracker::Cause::StoreLock, tracker::Cause::Unclassified]
    );
}

#[test]
fn a_program_names_the_cause_of_what_it_hands_back_and_of_what_it_cannot_do() {
    let harness = Harness::new();
    let unit = works(
        &harness,
        |cx, _| {
            let why = String::from("the words stay as they are");
            if cx.attempt() == 1 {
                cx.name_cause("session ended");
                return Ok(Outcome::HandedBack { why });
            }
            cx.name_cause("store lock");
            Ok(Outcome::Cant { why })
        },
        2,
    );
    let named = |name: &str| tracker::Cause::Named(name.to_owned());
    assert_eq!(
        causes_of(&harness, unit),
        [named("session ended"), named("store lock")],
        "a name spelled as one of wf's own causes stays the program's"
    );
    let store = harness.store();
    let stuck = tracker::stuck_units(store.sql().unwrap()).unwrap();
    assert_eq!(stuck[0].cause.to_string(), "store lock");
    assert_eq!(stuck[0].incident, None);
    assert_eq!(stuck[0].why, "can't: the words stay as they are");
}

#[test]
fn a_unit_with_a_question_needs_the_owner_whatever_its_program_named() {
    let harness = Harness::new();
    let unit = works(
        &harness,
        |cx, _| {
            cx.name_cause("gate failed");
            Ok(Outcome::Needs {
                question: String::from("which greeting?"),
            })
        },
        1,
    );
    assert_eq!(causes_of(&harness, unit), [tracker::Cause::NeedsOwner]);
}

const SESSION_RESULT: &str = "UPDATE OF result ON main.effect WHEN NEW.kind = 'session'";
const ANY_MOVE_OF_A_UNIT: &str = "INSERT ON main.transition WHEN NEW.machine = 'unit'";
const OWN_COMMIT: &str = "the session's own commit";
const PAGES_LEFT: i64 = 256;

fn cannot_grow_for(store: &Store, writes: &[&str]) {
    let conn = store.sql().unwrap();
    let pragma = |name: &str| -> i64 {
        conn.pragma_query_value(None, name, |row| row.get(0))
            .unwrap()
    };
    let most = pragma("page_count") + PAGES_LEFT;
    let more_than_is_left = pragma("page_size") * PAGES_LEFT * 2;
    conn.pragma_update_and_check(None, "max_page_count", most, |_| Ok(()))
        .unwrap();
    for (at, write) in writes.iter().enumerate() {
        conn.execute_batch(&format!(
            "CREATE TEMP TRIGGER needs_more_room_{at} AFTER {write} BEGIN
               INSERT INTO meta (key, value) VALUES ('more', printf('%.*c', {more_than_is_left}, 'x'));
             END"
        ))
        .unwrap();
    }
}

fn says_the_store_is_full(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |error| error.source())
        .filter_map(|error| error.downcast_ref::<rusqlite::Error>())
        .any(|error| error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull))
}

fn refused_as_full(settled: &Settled) -> (bool, bool) {
    let ended = matches!(&settled.ended, Err(Stop::Broken(error)) if says_the_store_is_full(error));
    let wrote = matches!(&settled.wrote, Err(error) if says_the_store_is_full(error));
    (ended, wrote)
}

fn commits_its_own() -> SessionPlan {
    let commit = ["commit", "-q", "--allow-empty", "-m", OWN_COMMIT];
    SessionPlan {
        git_first: vec![commit.map(String::from).to_vec()],
        ..SessionPlan::done("hello, world")
    }
}

fn claimed_with_a_session_planned() -> (Harness, UnitId) {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let unit = harness.claim("fix the greeting").unit.id;
    harness.plan(commits_its_own());
    (harness, unit)
}

fn lands_with(
    harness: &Harness,
    holder: &str,
    mode: Mode,
    cannot_grow: &[&str],
) -> Result<Vec<Settled>, lane::Error> {
    let mut store = harness.store();
    if !cannot_grow.is_empty() {
        cannot_grow_for(&store, cannot_grow);
    }
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = holder.to_owned();
    let programs = Programs::new().with("unit", fix_and_land);
    lane::work(&mut setup, &programs, mode)
}

fn one_settled(settled: Result<Vec<Settled>, lane::Error>) -> Settled {
    let mut settled = settled.unwrap();
    assert_eq!(settled.len(), 1, "{settled:?}");
    settled.remove(0)
}

fn stands(harness: &Harness, unit: UnitId) -> (State, u32) {
    let found = Tracker::new(&mut harness.store()).show(unit).unwrap().0;
    (found.state, found.attempt)
}

fn session_result_is_written(harness: &Harness) -> bool {
    effects(harness)
        .iter()
        .any(|(attempt, _, kind, ended)| (*attempt, kind.as_str(), *ended) == (1, "session", true))
}

fn the_lease_lapses_and_the_unit_is_handed_back(harness: &Harness, unit: UnitId) {
    assert!(harness.expire().is_empty(), "its lease still runs");
    harness.clock.advance(TTL + SignedDuration::from_mins(1));
    assert_eq!(harness.expire().len(), 1);
    assert_eq!(stands(harness, unit), (State::Queued, 1));
}

fn landed_once_with_the_sessions_commit(harness: &Harness, unit: UnitId, attempt: u32) {
    assert_eq!(stands(harness, unit), (State::Done, attempt));
    let finished = Tracker::new(&mut harness.store())
        .show(unit)
        .unwrap()
        .1
        .iter()
        .filter(|moved| moved.event == Event::Finish)
        .count();
    assert_eq!(finished, 1);
    let landed = git(&harness.origin, &["log", "--format=%s", "main"]);
    let own = landed.lines().filter(|line| *line == OWN_COMMIT).count();
    assert_eq!(own, 1, "{landed}");
    assert_eq!(support::remote_file(harness, GREETING), "hello, world");
}

fn no_job_started_twice(harness: &Harness) {
    let tags: Vec<String> = harness
        .sql()
        .prepare("SELECT tag FROM job")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(harness.os.starts().len(), tags.len(), "{tags:?}");
    let distinct: BTreeSet<&String> = tags.iter().collect();
    assert_eq!(distinct.len(), tags.len(), "{tags:?}");
    for check in ["check-greeting", "suite"] {
        assert_eq!(starts_of(harness, check).len(), 1, "{check}");
    }
}

fn recovers_once_the_store_grows(
    cannot_grow: &[&str],
    refused: (bool, bool),
    result_was_written: bool,
) {
    for lapses in [false, true] {
        let (harness, unit) = claimed_with_a_session_planned();
        let settled = one_settled(lands_with(&harness, "lane", Mode::Once, cannot_grow));
        assert_eq!(refused_as_full(&settled), refused, "{settled:?}");
        assert_eq!(session_result_is_written(&harness), result_was_written);
        assert_eq!(stands(&harness, unit), (State::Claimed, 1));

        let (holder, attempt) = if lapses {
            the_lease_lapses_and_the_unit_is_handed_back(&harness, unit);
            harness.plan(SessionPlan::says(Submitted::Done, "nothing was left to do"));
            ("another-lane", 2)
        } else {
            ("lane", 1)
        };
        let settled = one_settled(lands_with(&harness, holder, Mode::Once, &[]));
        assert!(
            matches!(settled.ended, Ok(Outcome::Landed(_))),
            "{settled:?}"
        );
        landed_once_with_the_sessions_commit(&harness, unit, attempt);
        no_job_started_twice(&harness);
        assert_eq!(starts_of(&harness, "claude").len(), attempt as usize);
        assert_eq!(
            tracker::counted_attempts(harness.store().sql().unwrap(), unit, attempt).unwrap(),
            1,
            "a claim whose lane is gone costs no attempt"
        );
    }
}

#[test]
fn a_store_that_cannot_grow_as_a_sessions_result_is_written_loses_nothing_once_it_can() {
    recovers_once_the_store_grows(&[SESSION_RESULT, ANY_MOVE_OF_A_UNIT], (true, true), false);
}

#[test]
fn a_store_that_cannot_grow_as_the_attempt_is_settled_loses_nothing_once_it_can() {
    recovers_once_the_store_grows(&[ANY_MOVE_OF_A_UNIT], (false, true), true);
}

#[test]
fn a_store_with_room_for_the_release_but_not_the_sessions_result_costs_an_attempt_and_a_session() {
    let (harness, unit) = claimed_with_a_session_planned();
    let settled = one_settled(lands_with(&harness, "lane", Mode::Once, &[SESSION_RESULT]));
    assert_eq!(refused_as_full(&settled), (true, false), "{settled:?}");
    assert!(!session_result_is_written(&harness));
    assert_eq!(stands(&harness, unit), (State::Queued, 1));
    assert_eq!(causes_of(&harness, unit), [tracker::Cause::Disk]);

    harness.plan(SessionPlan::says(Submitted::Done, "nothing was left to do"));
    one_settled(lands_with(&harness, "lane", Mode::Once, &[]));
    landed_once_with_the_sessions_commit(&harness, unit, 2);
    no_job_started_twice(&harness);
    assert_eq!(starts_of(&harness, "claude").len(), 2);
    assert_eq!(
        tracker::counted_attempts(harness.store().sql().unwrap(), unit, 2).unwrap(),
        2
    );
}

#[test]
fn a_lane_on_a_store_that_cannot_grow_ends_only_when_it_goes_on_to_claim_another_unit() {
    let (harness, unit) = claimed_with_a_session_planned();
    let full = [ANY_MOVE_OF_A_UNIT];
    let settled = one_settled(lands_with(&harness, "lane", Mode::UntilEmpty, &full));
    assert_eq!(refused_as_full(&settled), (false, true), "{settled:?}");

    let behind = add(&harness);
    for _ in 0..2 {
        let ended = lands_with(&harness, "lane", Mode::UntilEmpty, &full).unwrap_err();
        assert!(says_the_store_is_full(&ended), "{ended:?}");
        assert_eq!(stands(&harness, unit), (State::Claimed, 1));
        assert_eq!(stands(&harness, behind), (State::Queued, 0));
    }

    harness.plan(SessionPlan::writes("behind.txt", "behind"));
    let settled = lands_with(&harness, "lane", Mode::UntilEmpty, &[]).unwrap();
    assert_eq!(settled.len(), 2, "{settled:?}");
    landed_once_with_the_sessions_commit(&harness, unit, 1);
    assert_eq!(stands(&harness, behind), (State::Done, 1));
}
