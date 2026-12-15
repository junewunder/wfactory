#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Clock, Cx, Mode, Outcome, Programs, Stop};
use machines::unit::State;
use support::Harness;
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
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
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
