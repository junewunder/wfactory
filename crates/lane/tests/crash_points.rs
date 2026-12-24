#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use lane::{Clock, Mode, Programs};
use os::{JobName, Os};
use support::crash_points::{
    BothWays, NamesSteps, at_every_chosen_point, at_no_point_and_then_every_point,
    at_no_point_and_then_every_point_in, at_no_point_and_then_once_in_each,
    crashed_and_put_back_at_every_point, panic_at, points_of, remember_what_is_in,
};
use support::left_behind::read_by_a_restart;
use support::{Harness, exited};

const NOTE: &str = "note.txt";

fn note(harness: &Harness) -> PathBuf {
    harness.state_dir.join(NOTE)
}

fn job() -> JobName {
    JobName::new("wf-a-1").unwrap()
}

fn differs_after(happens: impl FnOnce(&Harness, &rusqlite::Connection, &dyn Clock)) -> bool {
    let harness = Harness::new();
    std::fs::write(note(&harness), "one").unwrap();
    let store = harness.store();
    let sql = harness.sql();
    sql.execute("CREATE TABLE seen (what TEXT)", []).unwrap();
    harness.os.set(&job(), os::Observed::Starting);
    let clock = panic_at(&harness, None);
    clock.now();
    happens(&harness, &sql, &clock);
    clock.now();
    drop((store, sql));
    match points_of(&clock).differing.as_slice() {
        [0] => false,
        [0, 1] => true,
        other => panic!("the first point is not kept: {other:?}"),
    }
}

#[test]
fn a_point_after_a_change_that_outlives_a_crash_is_kept() {
    assert!(
        differs_after(|harness, _, _| std::fs::write(note(harness), "two").unwrap()),
        "a changed file"
    );
    assert!(
        differs_after(|harness, _, _| std::fs::remove_file(note(harness)).unwrap()),
        "a removed file"
    );
    assert!(
        differs_after(|harness, _, _| std::fs::write(harness.root.join("made"), "").unwrap()),
        "a new empty file"
    );
    assert!(
        differs_after(|harness, _, _| std::fs::create_dir(harness.origin.join("made")).unwrap()),
        "a new folder"
    );
    assert!(
        differs_after(|_, sql, _| {
            sql.execute("INSERT INTO seen VALUES ('a row')", [])
                .unwrap();
        }),
        "a changed row"
    );
    assert!(
        differs_after(|harness, _, _| harness.os.set(&job(), exited(0))),
        "a scripted job that moved on"
    );
    assert!(
        differs_after(|_, _, clock| clock.sleep(SignedDuration::from_secs(1))),
        "a sleep"
    );
}

#[test]
fn a_point_after_a_mere_read_is_skipped() {
    assert!(!differs_after(|_, _, _| {}), "nothing");
    assert!(
        !differs_after(|harness, _, _| {
            std::fs::read(note(harness)).unwrap();
            support::remote_head(harness);
        }),
        "a file and a ref"
    );
    assert!(
        !differs_after(|_, sql, _| {
            sql.query_row("SELECT count(*) FROM unit", [], |row| row.get::<_, i64>(0))
                .unwrap();
        }),
        "a row"
    );
    assert!(
        !differs_after(|_, _, clock| {
            clock.awake();
        }),
        "the clock"
    );
}

#[test]
fn a_point_after_a_change_nothing_reads_on_a_restart_is_skipped() {
    let harness = Harness::new();
    let gh = support::fake_gh::FakeGh::new(&harness);
    gh.run(&["api", "rate_limit"]);
    let clock = panic_at(&harness, None);
    clock.now();
    gh.run(&["api", "rate_limit"]);
    clock.now();
    assert_eq!(gh.calls().len(), 2);
    assert_eq!(points_of(&clock).differing, [0]);
}

fn writes_and_removes_its_note(harness: &Harness, clock: &dyn Clock) {
    clock.now();
    clock.now();
    std::fs::write(note(harness), "one").unwrap();
    clock.now();
    clock.now();
    std::fs::remove_file(note(harness)).unwrap();
    clock.now();
}

#[test]
fn a_sweep_crashes_at_each_point_that_differs_from_the_one_before_it_and_at_no_other() {
    let left = at_no_point_and_then_every_point(
        Harness::new,
        writes_and_removes_its_note,
        |harness, at| (at, note(harness).exists()),
    );
    assert_eq!(left, [(Some(0), false), (Some(2), true), (Some(4), false)]);
}

#[test]
fn a_case_starts_from_its_own_point_whatever_the_case_before_it_did() {
    const POINTS: u32 = 70;
    let passes_many_points = || {
        let harness = Harness::new();
        let passed = Arc::new(Mutex::new(0));
        remember_what_is_in(&passed);
        (harness, passed)
    };
    let found = at_no_point_and_then_every_point(
        passes_many_points,
        |(harness, passed), clock| {
            for point in 0..POINTS {
                *passed.lock().unwrap() = point;
                std::fs::write(note(harness), point.to_string()).unwrap();
                clock.now();
                clock.sleep(SignedDuration::from_secs(1));
            }
        },
        |(harness, passed), at| {
            let seen = (
                at.unwrap_or(POINTS - 1),
                std::fs::read_to_string(note(harness)).unwrap(),
                *passed.lock().unwrap(),
                harness.clock.now().duration_since(support::start()),
                harness.os.observe(&job()),
            );
            *passed.lock().unwrap() = 0;
            std::fs::write(harness.state_dir.join("left"), "by this case").unwrap();
            std::fs::remove_dir_all(&harness.origin).unwrap();
            harness.os.set(&job(), exited(1));
            harness.clock.advance(SignedDuration::from_hours(1));
            seen
        },
    );
    let expected: Vec<_> = (0..POINTS)
        .map(|point| {
            (
                point,
                point.to_string(),
                point,
                SignedDuration::from_secs(point.into()),
                os::Observed::Absent,
            )
        })
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn a_case_started_from_a_saved_world_sees_what_a_case_crashed_at_that_point_saw() {
    let lands_a_unit = || {
        let harness = with_a_unit();
        harness.plan(support::SessionPlan::done("hello, world"));
        harness
    };
    let points = crashed_and_put_back_at_every_point(
        lands_a_unit,
        |harness, clock| {
            let mut store = harness.store();
            lane::work(
                &mut harness.setup_on(&mut store, &harness.worker, clock),
                &Programs::new().with("unit", support::fix_and_check),
                Mode::UntilEmpty,
            )
            .unwrap();
        },
        read_by_a_restart,
    );
    assert!(points.len() > 20, "{}", points.len());
    for BothWays {
        place,
        crashed,
        put_back,
    } in points
    {
        for what in crashed.keys().chain(put_back.keys()) {
            assert_eq!(put_back.get(what), crashed.get(what), "{what} at {place}");
        }
    }
}

#[test]
fn a_step_that_changes_nothing_is_crashed_in_once_if_the_sweep_names_it() {
    let looks_twice = |harness: &Harness, clock: &dyn Clock| {
        for step in ["reads", "writes", "looks", "looks", "ends"] {
            let naming = NamesSteps {
                clock,
                step: &|| step,
            };
            naming.now();
            if step == "reads" {
                std::fs::write(note(harness), "one").unwrap();
            }
        }
    };
    let crashed = at_every_chosen_point(
        |points| points.and_the_first_in_each(&["writes", "looks", "never reached"]),
        Harness::new,
        looks_twice,
        |harness, _| note(harness).exists(),
    );
    assert_eq!(crashed, [(0, false), (1, true), (2, true)]);
}

fn with_a_unit() -> Harness {
    let harness = Harness::new();
    tracker::Tracker::new(&mut harness.store())
        .add("a unit", "", "unit", harness.clock.now())
        .unwrap();
    harness
}

fn reviews_twice_around_a_push(harness: &Harness, clock: &dyn Clock) {
    clock.now();
    for (seq, kind) in (0u32..).zip(["review", "push", "review"]) {
        harness
            .sql()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (1, 1, ?1, ?2, '{}', 0)",
                rusqlite::params![seq, kind],
            )
            .unwrap();
        clock.now();
        std::fs::write(note(harness), format!("{kind} {seq}")).unwrap();
        clock.now();
    }
}

#[test]
fn a_sweep_of_its_own_steps_crashes_at_every_differing_point_of_these_and_in_no_other_step() {
    let own = ["push 1", "review 2"];
    let crashed_at = at_no_point_and_then_every_point_in(
        &own,
        with_a_unit,
        reviews_twice_around_a_push,
        |_, at| at,
    );
    assert_eq!(crashed_at, [3, 4, 5, 6].map(Some));
    let once_in_each = at_no_point_and_then_once_in_each(
        &own,
        with_a_unit,
        reviews_twice_around_a_push,
        |_, at| at,
    );
    assert_eq!(once_in_each, [3, 5].map(Some));
}

#[test]
#[should_panic(expected = "no crash in review 3, which the sweep names as its own")]
fn a_sweep_whose_run_never_reaches_one_of_its_own_steps_is_refused() {
    at_no_point_and_then_every_point_in(
        &["review 2", "review 3"],
        with_a_unit,
        reviews_twice_around_a_push,
        |_, _| (),
    );
}

#[test]
#[should_panic(expected = "the uninterrupted run passed no crash point")]
fn a_sweep_whose_run_reads_no_clock_is_refused() {
    at_no_point_and_then_every_point(Harness::new, |_, _| (), |_, _| ());
}

#[test]
#[should_panic(expected = "make no other harness on this thread")]
fn an_uninterrupted_run_on_another_harness_than_the_one_made_last_is_refused() {
    let first = Harness::new();
    let _second = Harness::new();
    panic_at(&first, None).now();
}
