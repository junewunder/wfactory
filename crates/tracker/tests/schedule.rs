#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Barrier};

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{Error, Every, Schedule};
use uuid::Uuid;

const MINUTE: SignedDuration = SignedDuration::from_mins(1);

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Db {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
}

impl Db {
    fn new() -> Db {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        Store::open(&path, Uuid::from_u128(1)).unwrap();
        Db { _dir: dir, path }
    }

    fn store(&self) -> Store {
        Store::open(&self.path, Uuid::from_u128(1)).unwrap()
    }
}

fn every(name: &str) -> Every<'_> {
    Every {
        name,
        interval: MINUTE,
    }
}

#[test]
fn a_function_never_run_is_due_and_once_run_is_not_due_again_until_its_interval_passes_after_it_ended()
 {
    let db = Db::new();
    let mut store = db.store();
    let mut schedule = Schedule::new(&mut store);
    let functions = [every("file-unwritten")];
    let taken = schedule
        .take_due(&functions, "lane-a", at(0))
        .unwrap()
        .unwrap();
    assert_eq!((taken.name.as_str(), taken.run), ("file-unwritten", 1));
    assert!(schedule.end(&taken, None, at(2)).unwrap());
    assert_eq!(
        schedule.take_due(&functions, "lane-a", at(61)).unwrap(),
        None
    );
    let again = schedule
        .take_due(&functions, "lane-a", at(62))
        .unwrap()
        .unwrap();
    assert_eq!(again.run, 2);
}

#[test]
fn two_lanes_taking_at_once_never_both_get_one_function() {
    let db = Db::new();
    let lanes = 8;
    let barrier = Arc::new(Barrier::new(lanes));
    let takers: Vec<_> = (0..lanes)
        .map(|lane| {
            let path = db.path.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let mut store = Store::open(&path, Uuid::from_u128(1)).unwrap();
                barrier.wait();
                Schedule::new(&mut store)
                    .take_due(&[every("file-unwritten")], &format!("lane-{lane}"), at(0))
                    .unwrap()
            })
        })
        .collect();
    let taken: Vec<_> = takers
        .into_iter()
        .filter_map(|taker| taker.join().unwrap())
        .collect();
    assert_eq!(taken.len(), 1, "{taken:?}");
}

#[test]
fn a_run_whose_lane_died_is_taken_again_after_its_interval_and_the_late_end_is_dropped() {
    let db = Db::new();
    let mut store = db.store();
    let mut schedule = Schedule::new(&mut store);
    let functions = [every("file-unwritten")];
    let died = schedule
        .take_due(&functions, "lane-a", at(0))
        .unwrap()
        .unwrap();
    assert_eq!(
        schedule.take_due(&functions, "lane-b", at(30)).unwrap(),
        None
    );
    let retaken = schedule
        .take_due(&functions, "lane-b", at(60))
        .unwrap()
        .unwrap();
    assert_eq!((retaken.run, died.run), (2, 1));
    assert!(!schedule.end(&died, Some("late"), at(61)).unwrap());
    assert!(schedule.row("file-unwritten").unwrap().unwrap().running());
    assert!(schedule.end(&retaken, None, at(62)).unwrap());
    let row = schedule.row("file-unwritten").unwrap().unwrap();
    assert_eq!(
        (row.holder.as_str(), row.ended_run, row.error),
        ("lane-b", Some(2), None)
    );
}

#[test]
fn a_failure_is_kept_on_the_row_beside_when_it_started_and_ended() {
    let db = Db::new();
    let mut store = db.store();
    let mut schedule = Schedule::new(&mut store);
    let taken = schedule
        .take_due(&[every("file-unwritten")], "lane-a", at(0))
        .unwrap()
        .unwrap();
    schedule
        .end(&taken, Some("src/toy is missing"), at(3))
        .unwrap();
    let listed = schedule.list().unwrap();
    assert_eq!(listed.len(), 1);
    let row = &listed[0];
    assert_eq!(
        (
            row.started_at,
            row.ended_at,
            row.error.as_deref(),
            row.running()
        ),
        (at(0), Some(at(3)), Some("src/toy is missing"), false)
    );
}

#[test]
fn the_function_waiting_longest_is_taken_first() {
    let db = Db::new();
    let mut store = db.store();
    let mut schedule = Schedule::new(&mut store);
    for (name, second) in [("b", 0), ("a", 10)] {
        let taken = schedule.take_now(every(name), "owner", at(second)).unwrap();
        schedule.end(&taken, None, at(second)).unwrap();
    }
    let functions = [every("a"), every("b"), every("c")];
    let order: Vec<String> = (0..3)
        .map(|_| {
            schedule
                .take_due(&functions, "lane-a", at(100))
                .unwrap()
                .unwrap()
                .name
        })
        .collect();
    assert_eq!(order, ["c", "b", "a"]);
}

#[test]
fn running_one_by_hand_is_refused_while_a_lane_runs_it_and_names_the_lane() {
    let db = Db::new();
    let mut store = db.store();
    let mut schedule = Schedule::new(&mut store);
    schedule
        .take_due(&[every("file-unwritten")], "lane-a", at(0))
        .unwrap();
    let refused = schedule
        .take_now(every("file-unwritten"), "owner", at(10))
        .unwrap_err();
    assert!(
        matches!(refused, Error::ScheduleRunning { .. }),
        "{refused}"
    );
    assert!(refused.to_string().contains("lane-a"), "{refused}");
    assert_eq!(
        schedule
            .take_now(every("file-unwritten"), "owner", at(60))
            .unwrap()
            .run,
        2
    );
}

#[test]
fn a_name_outside_the_rule_is_refused_naming_the_rule() {
    let db = Db::new();
    let mut store = db.store();
    let refused = Schedule::new(&mut store)
        .take_now(every("File Unwritten"), "owner", at(0))
        .unwrap_err();
    assert!(
        refused.to_string().contains("lowercase letters"),
        "{refused}"
    );
}

fn every_thirty_seconds(name: &str) -> Every<'_> {
    Every {
        name,
        interval: SignedDuration::from_secs(30),
    }
}

const HOUR: i64 = 3600;

#[test]
fn a_run_dated_an_hour_ahead_is_due_now_and_one_ten_seconds_ago_or_a_second_ahead_waits() {
    for (started, ended, due) in [
        (HOUR, HOUR, true),
        (-60, HOUR, true),
        (HOUR, -60, true),
        (-10, -10, false),
        (1, 1, false),
    ] {
        let db = Db::new();
        let mut store = db.store();
        let mut schedule = Schedule::new(&mut store);
        let every = every_thirty_seconds("file-unwritten");
        let before = schedule.take_now(every, "lane-a", at(started)).unwrap();
        schedule.end(&before, None, at(ended)).unwrap();
        let taken = schedule.take_due(&[every], "lane-b", at(0)).unwrap();
        assert_eq!(
            taken.is_some(),
            due,
            "started {started}s and ended {ended}s from now"
        );
    }
}

#[test]
fn a_run_dated_a_second_ahead_is_due_once_its_interval_passes() {
    let db = Db::new();
    let mut store = db.store();
    let mut schedule = Schedule::new(&mut store);
    let every = every_thirty_seconds("file-unwritten");
    let before = schedule.take_now(every, "lane-a", at(1)).unwrap();
    schedule.end(&before, None, at(1)).unwrap();
    assert_eq!(schedule.take_due(&[every], "lane-b", at(30)).unwrap(), None);
    assert!(
        schedule
            .take_due(&[every], "lane-b", at(31))
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_function_taken_after_the_clock_was_set_back_is_not_taken_again_while_it_runs() {
    let db = Db::new();
    let mut store = db.store();
    let mut schedule = Schedule::new(&mut store);
    let every = every_thirty_seconds("file-unwritten");
    let before = schedule.take_now(every, "lane-a", at(HOUR)).unwrap();
    schedule.end(&before, None, at(HOUR)).unwrap();
    assert!(
        schedule
            .take_due(&[every], "lane-a", at(0))
            .unwrap()
            .is_some()
    );
    assert_eq!(
        schedule.take_due(&[every], "lane-b", at(1)).unwrap(),
        None,
        "the end still on the row is the run before's"
    );
    assert!(matches!(
        schedule.take_now(every, "owner", at(1)),
        Err(Error::ScheduleRunning { .. })
    ));
}

#[test]
fn a_function_dated_ahead_goes_before_one_that_is_always_due() {
    let db = Db::new();
    let mut store = db.store();
    let mut schedule = Schedule::new(&mut store);
    for (name, second) in [("busy", -100), ("quiet", HOUR)] {
        let taken = schedule
            .take_now(every_thirty_seconds(name), "lane-a", at(second))
            .unwrap();
        schedule.end(&taken, None, at(second)).unwrap();
    }
    let functions = [every_thirty_seconds("busy"), every_thirty_seconds("quiet")];
    let taken = schedule
        .take_due(&functions, "lane-a", at(0))
        .unwrap()
        .unwrap();
    assert_eq!(taken.name, "quiet");
}

#[test]
fn a_run_that_ended_late_is_due_again_an_interval_after_it_ended() {
    let db = Db::new();
    let mut store = db.store();
    let mut schedule = Schedule::new(&mut store);
    let functions = [every("file-unwritten")];
    let taken = schedule
        .take_due(&functions, "lane-a", at(0))
        .unwrap()
        .unwrap();
    schedule
        .end(&taken, Some("ran past its interval"), at(60))
        .unwrap();
    assert_eq!(
        schedule.take_due(&functions, "lane-a", at(61)).unwrap(),
        None
    );
    assert!(
        schedule
            .take_due(&functions, "lane-a", at(120))
            .unwrap()
            .is_some()
    );
}
