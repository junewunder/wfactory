#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{
    Acting, Cursor, Error, Grantable, NewUnit, NewsKind, On, Only, Run, Runs, STACK_LANDER_SEAT,
    StopTime, Tracker, UnitId, Up, news,
};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_hours(2);

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    (dir, store)
}

fn until_empty() -> Up {
    Up {
        lanes: Some(1),
        until_empty: Some(true),
        ..Up::default()
    }
}

fn open(store: &mut Store, up: &Up) -> Run {
    Runs::new(store).up(up, at(0)).unwrap().run
}

fn looks(store: &mut Store, run: &Run, seat: u32, minute: i64) {
    Runs::new(store)
        .found_nothing_to_do(run.id, seat, at(minute))
        .unwrap();
}

fn ends(store: &mut Store, run: &Run, minute: i64) -> Option<Run> {
    Runs::new(store)
        .end_once_out_of_work(run, || at(minute))
        .unwrap()
}

fn add(store: &mut Store, title: &str, labels: &[&str], needs: &[On], minute: i64) -> UnitId {
    let labels: Vec<String> = labels.iter().map(ToString::to_string).collect();
    Tracker::new(store)
        .add_unit(
            &NewUnit {
                title,
                kind: "unit",
                labels: &labels,
                needs,
                ..NewUnit::default()
            },
            at(minute),
        )
        .unwrap()
}

#[test]
fn a_run_ends_once_a_look_five_minutes_after_the_last_change_found_nothing() {
    let (_dir, mut store) = store();
    let run = open(&mut store, &until_empty());
    assert_eq!(ends(&mut store, &run, 60), None, "no lane has looked");
    looks(&mut store, &run, 1, 4);
    assert_eq!(ends(&mut store, &run, 60), None, "looked too early");
    looks(&mut store, &run, 1, 5);
    let added = add(&mut store, "came late", &[], &[], 6);
    assert_eq!(ends(&mut store, &run, 60), None, "a unit came since");
    Tracker::new(&mut store)
        .drop_unit(added, "not wanted", at(10))
        .unwrap();
    looks(&mut store, &run, 1, 14);
    assert_eq!(ends(&mut store, &run, 60), None, "a unit moved since");
    looks(&mut store, &run, 1, 15);
    let ended = ends(&mut store, &run, 16).unwrap();
    assert_eq!(
        (ended.until, ended.out_of_work_at, ended.ended_at),
        (Some(at(16)), Some(at(16)), None)
    );
    assert_eq!(ends(&mut store, &ended, 17), None, "it ends once");
}

#[test]
fn a_run_not_told_to_or_past_its_stop_time_never_runs_out_of_work() {
    for up in [
        Up {
            until_empty: None,
            ..until_empty()
        },
        Up {
            until: StopTime::At(at(10)),
            ..until_empty()
        },
    ] {
        let (_dir, mut store) = store();
        let run = open(&mut store, &up);
        looks(&mut store, &run, 1, 20);
        assert_eq!(ends(&mut store, &run, 20), None, "{up:?}");
        assert_eq!(Runs::new(&mut store).get(run.id).unwrap(), run);
    }
}

#[test]
fn every_group_of_lanes_that_takes_other_work_has_to_look_and_the_stack_lander_too() {
    let (_dir, mut store) = store();
    let kinds = ["issues", "issues", "docs"].map(String::from).to_vec();
    let run = open(
        &mut store,
        &Up {
            lanes: Some(3),
            kinds: Some(kinds),
            stack_lander: Some(true),
            ..until_empty()
        },
    );
    looks(&mut store, &run, 2, 10);
    assert_eq!(ends(&mut store, &run, 20), None, "docs were not looked at");
    looks(&mut store, &run, 3, 10);
    assert_eq!(ends(&mut store, &run, 20), None, "a stack may wait to land");
    looks(&mut store, &run, STACK_LANDER_SEAT, 10);
    assert!(
        ends(&mut store, &run, 20).is_some(),
        "lanes 1 and 2 look alike"
    );
}

#[test]
fn work_that_goes_on_or_will_be_claimed_without_the_owner_holds_the_run() {
    let holds = |prepare: &dyn Fn(&mut Store)| {
        let (_dir, mut store) = store();
        let run = open(
            &mut store,
            &Up {
                only: Only::Labels(vec![String::from("docs")]),
                ..until_empty()
            },
        );
        prepare(&mut store);
        looks(&mut store, &run, 1, 30);
        ends(&mut store, &run, 30).is_none()
    };
    let claimed = |store: &mut Store, labels: &[&str]| {
        add(store, "worked on", labels, &[], 1);
        Tracker::new(store)
            .claim("someone", TTL, at(1))
            .unwrap()
            .unwrap()
    };
    let later = || [On::Time(at(600))];
    assert!(!holds(&|_| ()), "nothing at all");
    assert!(holds(&|store| {
        claimed(store, &["docs"]);
    }));
    assert!(
        holds(&|store| {
            add(store, "waits for a time", &["docs"], &later(), 2);
        }),
        "a queued unit whose time comes by itself"
    );
    assert!(
        !holds(&|store| {
            add(store, "waits for a time", &["api"], &later(), 2);
        }),
        "no lane of the run takes it"
    );
    assert!(
        !holds(&|store| {
            let claim = claimed(store, &["docs"]);
            Tracker::new(store)
                .escalate(claim.unit.id, claim.attempt, "which one?", at(2))
                .unwrap();
            add(store, "after it", &["docs"], &[On::Unit(claim.unit.id)], 2);
        }),
        "a stuck unit and one that needs it wait on the owner"
    );
}

#[test]
fn news_says_the_run_ran_out_of_work_and_names_every_unit_left_to_the_owner() {
    let (_dir, mut store) = store();
    let run = open(
        &mut store,
        &Up {
            only: Only::Labels(vec![String::from("docs")]),
            ..until_empty()
        },
    );
    let stuck = add(&mut store, "pick a name", &["docs"], &[], 1);
    let claim = Tracker::new(&mut store)
        .claim("lane-1", TTL, at(1))
        .unwrap()
        .unwrap();
    Tracker::new(&mut store)
        .escalate(stuck, claim.attempt, "which name?\nmore of it", at(2))
        .unwrap();
    let needs = add(&mut store, "use the name", &["docs"], &[On::Unit(stuck)], 2);
    let other = add(&mut store, "change the api", &["api"], &[], 2);
    looks(&mut store, &run, 1, 7);
    let ended = ends(&mut store, &run, 7).unwrap();
    assert!(Runs::new(&mut store).close(&ended, || at(8)).unwrap());
    let says: Vec<String> = news(store.sql().unwrap(), Cursor::START, at(9), "no limit")
        .unwrap()
        .items
        .into_iter()
        .filter(|item| item.kind == NewsKind::RunEnded)
        .map(|item| item.says)
        .collect();
    let [says] = says.as_slice() else {
        panic!("{says:?}");
    };
    let starts = format!(
        "run {} ran out of work and ended. It left 0 ready to land, 1 stuck, 2 queued and 0 waiting. Not waiting, but left for you: \"pick a name\" (unit {stuck}) is stuck: which name?; \"use the name\" (unit {needs}) is queued and needs ",
        run.id
    );
    assert!(says.starts_with(&starts), "{says}");
    let ends =
        format!("; \"change the api\" (unit {other}) is queued, and no lane of the run takes it");
    assert!(says.ends_with(&ends), "{says}");
}

#[test]
fn a_run_keeps_the_option_until_told_otherwise_and_up_brings_one_out_of_work_back() {
    let (_dir, mut store) = store();
    let run = open(&mut store, &until_empty());
    assert!(run.until_empty);
    looks(&mut store, &run, 1, 5);
    assert!(ends(&mut store, &run, 5).is_some());
    let back = Runs::new(&mut store).up(&Up::default(), at(6)).unwrap().run;
    assert_eq!(
        (back.until_empty, back.until, back.out_of_work_at),
        (true, None, None)
    );
    assert_eq!(ends(&mut store, &back, 7), None, "the look came before up");
    let off = Up {
        until_empty: Some(false),
        ..Up::default()
    };
    let overseer = Acting::new("overseer-1", "more work may come").unwrap();
    let refused = Runs::new(&mut store)
        .acting(&overseer)
        .up(&off, at(8))
        .unwrap_err();
    assert!(
        matches!(&refused, Error::NotGranted(refused) if refused.missing == [Grantable::LaterStop]),
        "{refused}"
    );
    let told = Runs::new(&mut store).up(&off, at(9)).unwrap().run;
    assert!(!told.until_empty);
    looks(&mut store, &told, 1, 60);
    assert_eq!(ends(&mut store, &told, 60), None);
}
