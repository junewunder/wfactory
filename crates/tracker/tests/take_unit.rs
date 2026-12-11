#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use machines::unit::{Event, State};
use store::Store;
use tracker::{Claim, NewQuestion, NewUnit, NotTaken, On, QuestionRef, Tracker, UnitId};
use uuid::Uuid;

const WEEK: SignedDuration = SignedDuration::from_hours(24 * 7);
const SESSION: &str = "t3-thread-a1";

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
        Db { _dir: dir, path }
    }

    fn store(&self) -> Store {
        Store::open(&self.path, Uuid::from_u128(1)).unwrap()
    }
}

fn taken(outcome: Result<Claim, NotTaken>) -> Claim {
    outcome.unwrap_or_else(|not| panic!("expected to take it, but {not}"))
}

fn events(tracker: &Tracker<'_>, id: UnitId) -> Vec<Event> {
    tracker
        .show(id)
        .unwrap()
        .1
        .iter()
        .map(|transition| transition.event)
        .collect()
}

#[test]
fn a_session_takes_the_unit_it_names_ahead_of_the_queue_with_a_lease_of_its_own() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    tracker
        .add("first in the queue", "", "unit", at(0))
        .unwrap();
    let named = tracker.add("the one named", "", "unit", at(0)).unwrap();
    let claim = taken(tracker.take_unit(named, SESSION, WEEK, at(1)).unwrap());
    assert_eq!((claim.unit.id, claim.attempt), (named, 1));
    assert_eq!(claim.unit.state, State::Claimed);
    assert_eq!(claim.unit.holder.as_deref(), Some(SESSION));
    assert_eq!(claim.unit.lease_until, Some(at(1) + WEEK));
    assert_eq!(
        tracker
            .take_unit(named, "t3-thread-b2", WEEK, at(2))
            .unwrap(),
        Err(NotTaken::HeldBy {
            holder: SESSION.to_owned(),
            until: Some(at(1) + WEEK),
        })
    );
    let lane = tracker.claim("lane-1", WEEK, at(3)).unwrap().unwrap();
    assert_eq!(lane.unit.title, "first in the queue");
}

#[test]
fn a_stuck_or_parked_unit_is_put_back_and_claimed_in_one_go() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let stuck = tracker.add("stuck", "", "unit", at(0)).unwrap();
    let claim = tracker.claim("lane-1", WEEK, at(1)).unwrap().unwrap();
    tracker
        .escalate(stuck, claim.attempt, "can't", at(2))
        .unwrap();
    let parked = tracker.add("parked", "", "unit", at(3)).unwrap();
    tracker.park(parked, "later", at(4)).unwrap();
    let again = taken(tracker.take_unit(stuck, SESSION, WEEK, at(5)).unwrap());
    assert_eq!(again.attempt, 2);
    assert_eq!(
        events(&tracker, stuck),
        [Event::Claim, Event::Escalate, Event::Requeue, Event::Claim]
    );
    taken(tracker.take_unit(parked, SESSION, WEEK, at(6)).unwrap());
    assert_eq!(
        events(&tracker, parked),
        [Event::Park, Event::Unpark, Event::Claim]
    );
}

#[test]
fn a_unit_whose_needs_are_unmet_or_whose_work_is_past_is_refused_with_why_and_left_as_it_was() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    tracker
        .add_question(
            &NewQuestion {
                name: Some("which"),
                title: "Which way?",
                ..NewQuestion::default()
            },
            at(0),
        )
        .unwrap();
    let blocked = tracker
        .add_unit(
            &NewUnit {
                title: "blocked",
                body: "",
                kind: "unit",
                needs: &[On::Question(QuestionRef::Name(String::from("which")))],
                ..NewUnit::default()
            },
            at(0),
        )
        .unwrap();
    tracker.park(blocked, "later", at(1)).unwrap();
    let refused = tracker.take_unit(blocked, SESSION, WEEK, at(2)).unwrap();
    let Err(NotTaken::Needs { unmet }) = &refused else {
        panic!("{refused:?}");
    };
    assert_eq!(unmet.len(), 1, "{unmet:?}");
    assert!(unmet[0].contains("Which way?"), "{unmet:?}");
    assert!(
        refused
            .unwrap_err()
            .to_string()
            .starts_with("it needs what is not met yet: ")
    );
    assert_eq!(tracker.show(blocked).unwrap().0.state, State::Parked);
    let done = tracker.add("done", "", "unit", at(3)).unwrap();
    let claim = tracker
        .take_unit(done, "lane-1", WEEK, at(4))
        .unwrap()
        .unwrap();
    tracker
        .finish(done, claim.attempt, "landed", at(5))
        .unwrap();
    let refused = tracker.take_unit(done, SESSION, WEEK, at(6)).unwrap();
    assert_eq!(refused, Err(NotTaken::PastTheWork { state: State::Done }));
    assert_eq!(refused.unwrap_err().to_string(), "it is done");
}
