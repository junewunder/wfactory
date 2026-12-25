#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use os::Build;
use serde_json::json;
use store::Store;
use tracker::{
    Error, HandOff, LanderTakes, On, Onto, Outside, ReplayedUpTo, Resume, Run, RunMove, Runs,
    Tracker, Up, Wait,
};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_mins(30);

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

fn old() -> Build {
    Build::of(b"old")
}

fn new() -> Build {
    Build::of(b"new")
}

fn on_the_old_build() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    let up = Up {
        lanes: Some(1),
        ..Up::default()
    };
    let run = Runs::new(&mut store).up(&up, at(0)).unwrap().run;
    Runs::new(&mut store)
        .move_to_build(&run, &old(), || at(0))
        .unwrap();
    (dir, store)
}

fn told_from(
    store: &mut Store,
    build: Build,
    replayed: Option<ReplayedUpTo>,
    minute: i64,
) -> Result<Run, Error> {
    Runs::new(store)
        .onto(Onto { build, replayed })
        .up(&Up::default(), at(minute))
        .map(|opened| opened.run)
}

fn add(store: &mut Store, title: &str) -> tracker::UnitId {
    Tracker::new(store).add(title, "", "unit", at(0)).unwrap()
}

fn on(store: &mut Store, build: Build) -> Tracker<'_> {
    Tracker::new(store).working_on(Some(build))
}

fn events(store: &Store, run: &Run) -> Vec<String> {
    store
        .transitions("run_move", run.id.0)
        .unwrap()
        .into_iter()
        .map(|moved| moved.event)
        .collect()
}

#[test]
fn a_run_told_to_move_gives_nothing_new_to_the_build_it_leaves_and_all_of_it_to_the_other() {
    let (_dir, mut store) = on_the_old_build();
    let [handed_off, waits, queued] =
        ["handed off", "waits", "queued"].map(|title| add(&mut store, title));
    let claim = on(&mut store, old())
        .claim("lane-1", TTL, at(1))
        .unwrap()
        .unwrap();
    let hand_off = HandOff {
        commit: "c".repeat(40),
        base: "b".repeat(40),
        checked: json!({}),
        checks: json!([]),
        scope: None,
    };
    Tracker::new(&mut store)
        .hand_off(claim.unit.id, claim.attempt, &hand_off, at(1))
        .unwrap();
    let claim = on(&mut store, old())
        .claim("lane-1", TTL, at(1))
        .unwrap()
        .unwrap();
    assert_eq!(claim.unit.id, waits);
    let input = json!({"on": [On::Time(at(2))], "wake_on_stalled": false}).to_string();
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 0, 'wait', ?3, 0)",
            rusqlite::params![waits.0, claim.attempt, input],
        )
        .unwrap();
    Tracker::new(&mut store)
        .suspend(waits, claim.attempt, "", at(1))
        .unwrap();
    told_from(&mut store, new(), None, 3).unwrap();

    let moves = Wait::RunMoves { to: new() };
    let outside = [Outside {
        key: String::from("item-1"),
        title: String::from("an item"),
        body: String::new(),
        kind: String::from("unit"),
        labels: Vec::new(),
        payload: None,
        priority: 0,
    }];
    let every = LanderTakes::Every;
    let mut left = on(&mut store, old());
    assert_eq!(
        left.claim("lane-1", TTL, at(4)).unwrap(),
        Err(moves.clone())
    );
    assert_eq!(
        left.claim_outside("lane-1", TTL, at(4), &outside).unwrap(),
        Err(moves.clone())
    );
    assert_eq!(
        left.resume("lane-1", TTL, at(4)).unwrap(),
        Resume::RunMoves { to: new() }
    );
    assert_eq!(left.take(at(4), None, &every).unwrap(), None);
    assert_eq!(left.take_or_wait(at(4), None, &every).unwrap(), Err(moves));
    for (unit, state) in [
        (handed_off, State::ReadyToLand),
        (waits, State::Waiting),
        (queued, State::Queued),
    ] {
        assert_eq!(Tracker::new(&mut store).show(unit).unwrap().0.state, state);
    }

    let mut joined = on(&mut store, new());
    let taken = joined.take(at(5), None, &every).unwrap().unwrap();
    assert_eq!(taken.unit.id, handed_off);
    let resumed = joined.resume("lane-1", TTL, at(5)).unwrap();
    assert!(matches!(resumed, Resume::Resumed(claim) if claim.unit.id == waits));
    let claimed = joined.claim("lane-1", TTL, at(5)).unwrap().unwrap();
    assert_eq!(claimed.unit.id, queued);
    let claimed = joined.claim_outside("lane-1", TTL, at(5), &outside);
    assert!(claimed.unwrap().is_ok());
}

#[test]
fn a_move_stands_until_the_keeper_brings_the_run_there_or_up_from_the_runs_build_calls_it_off() {
    let (_dir, mut store) = on_the_old_build();
    let told = told_from(&mut store, new(), None, 3).unwrap();
    let moving = |to, minute| {
        Some(RunMove {
            to,
            since: at(minute),
        })
    };
    assert_eq!(told.moving, moving(new(), 3));
    assert!(told.on_build(&old()), "only the keeper moves the run");
    let again = told_from(&mut store, new(), None, 4).unwrap();
    assert_eq!(again.moving, moving(new(), 3), "the same move began once");
    let other = Build::of(b"other");
    let elsewhere = told_from(&mut store, other.clone(), None, 5).unwrap();
    assert_eq!(elsewhere.moving, moving(other, 5));
    let stays = told_from(&mut store, old(), None, 6).unwrap();
    assert_eq!(
        (stays.moving.as_ref(), stays.leaves_behind(&old())),
        (None, None)
    );
    let told = told_from(&mut store, new(), None, 7).unwrap();
    let arrived = Runs::new(&mut store)
        .move_to_build(&told, &new(), || at(8))
        .unwrap();
    assert_eq!(arrived.moving, None);
    assert_eq!(
        (arrived.leaves_behind(&old()), arrived.leaves_behind(&new())),
        (Some(&new()), None),
        "a lane of the old build that still runs takes nothing after the move either"
    );
    assert_eq!(
        events(&store, &told),
        ["tell", "tell", "call_off", "tell", "arrive"]
    );
}

#[test]
fn a_run_is_not_told_to_move_once_a_unit_was_taken_after_the_replay() {
    let (_dir, mut store) = on_the_old_build();
    let unit = add(&mut store, "say hello");
    let replayed = ReplayedUpTo::now(store.sql().unwrap()).unwrap();
    let claim = on(&mut store, old())
        .claim("lane-1", TTL, at(1))
        .unwrap()
        .unwrap();
    let refused = told_from(&mut store, new(), Some(replayed), 2);
    assert!(
        matches!(refused, Err(Error::TakenSinceTheReplay { unit: taken }) if taken == unit),
        "{refused:?}"
    );
    let run = Runs::new(&mut store).open_run().unwrap().unwrap();
    assert_eq!((run.moving, run.upped_at), (None, at(0)));
    let replayed = ReplayedUpTo::now(store.sql().unwrap()).unwrap();
    Tracker::new(&mut store)
        .renew(unit, claim.attempt, TTL, at(3))
        .unwrap();
    let told = told_from(&mut store, new(), Some(replayed), 4).unwrap();
    assert!(told.moving.is_some(), "a renewed lease takes nothing new");
}
