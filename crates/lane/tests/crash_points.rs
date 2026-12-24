#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

use jiff::SignedDuration;
use lane::Clock;
use os::JobName;
use support::crash_points::{
    NamesSteps, Points, Swept, at_every_point, at_no_point_and_then_every_point,
    at_no_point_and_then_every_point_in, at_no_point_and_then_once_in_each, panic_at, points_of,
};
use support::{Harness, exited, quiet_crashes};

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

#[test]
fn a_sweep_crashes_at_each_point_that_differs_from_the_one_before_it_and_at_no_other() {
    quiet_crashes();
    let crashed_at = Mutex::new(Vec::new());
    let left = at_no_point_and_then_every_point(|at| {
        let harness = Harness::new();
        crashed_at.lock().unwrap().extend(at);
        let clock = panic_at(&harness, at);
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            clock.now();
            clock.now();
            std::fs::write(note(&harness), "one").unwrap();
            clock.now();
            clock.now();
            std::fs::remove_file(note(&harness)).unwrap();
            clock.now();
        }))
        .is_err();
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: note(&harness).exists(),
        }
    });
    let mut crashed_at = crashed_at.into_inner().unwrap();
    crashed_at.sort_unstable();
    assert_eq!(crashed_at, [0, 2, 4]);
    assert_eq!(left, [false, true, false]);
}

#[test]
fn what_is_found_at_a_point_carries_the_number_of_that_point() {
    let points = Points {
        passed: 9,
        differing: vec![0, 7],
        for_their_step: vec![4],
        ..Points::default()
    };
    assert_eq!(
        at_every_point(&points, |at| at * 2),
        [(0, 0), (4, 8), (7, 14)]
    );
}

#[test]
fn a_step_that_changes_nothing_is_crashed_in_once_if_the_sweep_names_it() {
    let harness = Harness::new();
    let clock = panic_at(&harness, None);
    let steps = ["reads", "writes", "looks", "looks", "ends"];
    let step = || steps[clock.calls.load(Ordering::SeqCst) as usize];
    let naming = NamesSteps::on(&clock, &step);
    naming.now();
    std::fs::write(note(&harness), "one").unwrap();
    for _ in &steps[1..] {
        naming.now();
    }
    let points = naming.points_in_each(&["writes", "looks", "never reached"]);
    assert_eq!(points.differing, [0, 1]);
    assert_eq!(points.for_their_step, [2]);
}

fn in_a_run_of_two_reviews_around_a_push(at: Option<u32>) -> Swept<Option<u32>> {
    let harness = Harness::new();
    tracker::Tracker::new(&mut harness.store())
        .add("a unit", "", "unit", harness.clock.now())
        .unwrap();
    let clock = panic_at(&harness, at);
    let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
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
            std::fs::write(note(&harness), format!("{kind} {seq}")).unwrap();
            clock.now();
        }
    }))
    .is_err();
    Swept {
        crashed,
        clock_reads: clock.calls.into_inner(),
        found: at,
    }
}

#[test]
fn a_sweep_of_its_own_steps_crashes_at_every_differing_point_of_these_and_in_no_other_step() {
    quiet_crashes();
    let own = ["push 1", "review 2"];
    let crashed_at =
        at_no_point_and_then_every_point_in(&own, in_a_run_of_two_reviews_around_a_push);
    assert_eq!(crashed_at, [3, 4, 5, 6].map(Some));
    let once_in_each =
        at_no_point_and_then_once_in_each(&own, in_a_run_of_two_reviews_around_a_push);
    assert_eq!(once_in_each, [3, 5].map(Some));
}

#[test]
#[should_panic(expected = "no crash in review 3, which the sweep names as its own")]
fn a_sweep_whose_run_never_reaches_one_of_its_own_steps_is_refused() {
    quiet_crashes();
    at_no_point_and_then_every_point_in(
        &["review 2", "review 3"],
        in_a_run_of_two_reviews_around_a_push,
    );
}

#[test]
#[should_panic(expected = "make no other harness on this thread")]
fn an_uninterrupted_run_on_another_harness_than_the_one_made_last_is_refused() {
    let first = Harness::new();
    let _second = Harness::new();
    panic_at(&first, None).now();
}
