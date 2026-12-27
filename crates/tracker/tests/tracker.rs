#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::unit::{Event, State};
use store::Store;
use tracker::{
    AttemptsLeft, Claim, CountedSince, Error, NewUnit, On, QueuedDrop, Tracker, Unit, UnitId, Wait,
};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_secs(60);

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Db {
    _dir: tempfile::TempDir,
    path: PathBuf,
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

    fn raw(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.path).unwrap()
    }

    fn transition_count(&self) -> i64 {
        self.raw()
            .query_row("SELECT count(*) FROM transition", [], |row| row.get(0))
            .unwrap()
    }
}

fn claimed(outcome: Result<Claim, Wait>) -> Claim {
    match outcome {
        Ok(claim) => claim,
        Err(wait) => panic!("expected a claim, got {wait}"),
    }
}

fn unit(tracker: &Tracker, id: UnitId) -> Unit {
    tracker.show(id).unwrap().0
}

#[test]
fn claims_come_out_first_in_first_out() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let ids: Vec<UnitId> = ["one", "two", "three"]
        .iter()
        .map(|title| tracker.add(title, "", "unit", at(0)).unwrap())
        .collect();
    let mut order = Vec::new();
    for _ in 0..3 {
        order.push(claimed(tracker.claim("lane", TTL, at(1)).unwrap()).unit.id);
    }
    assert_eq!(order, ids);
    assert_eq!(tracker.claim("lane", TTL, at(1)).unwrap(), Err(Wait::Empty));
}

#[test]
fn a_queued_unit_goes_to_one_claim_only() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    tracker.add("only", "", "unit", at(0)).unwrap();
    let first = tracker.claim("a", TTL, at(1)).unwrap();
    let second = tracker.claim("b", TTL, at(1)).unwrap();
    assert_eq!(claimed(first).attempt, 1);
    assert_eq!(second, Err(Wait::Empty));
    assert_eq!(Wait::Empty.to_string(), "nothing queued");
}

#[test]
fn eight_trackers_on_one_file_claim_every_unit_exactly_once() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    for n in 0..40 {
        tracker
            .add(&format!("unit {n}"), "", "unit", at(0))
            .unwrap();
    }
    let path: &Path = &db.path;
    let mut claimed_ids: Vec<i64> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|lane| {
                scope.spawn(move || {
                    let mut store = Store::open(path, Uuid::from_u128(1)).unwrap();
                    let mut tracker = Tracker::new(&mut store);
                    let mut mine = Vec::new();
                    while let Ok(claim) =
                        tracker.claim(&format!("lane {lane}"), TTL, at(1)).unwrap()
                    {
                        mine.push(claim.unit.id.0);
                    }
                    mine
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap())
            .collect()
    });
    claimed_ids.sort_unstable();
    assert_eq!(claimed_ids, (1..=40).collect::<Vec<i64>>());
    assert_eq!(db.transition_count(), 40);
}

#[test]
fn an_expired_lease_goes_to_the_next_claim_and_fences_out_the_first_holder() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("slow", "", "unit", at(0)).unwrap();
    let first = claimed(tracker.claim("first", TTL, at(0)).unwrap());
    let later = at(0) + TTL + SignedDuration::from_secs(1);
    assert_eq!(
        tracker.claim("second", TTL, later).unwrap(),
        Err(Wait::Empty),
        "claiming never ends another's claim: only expire does"
    );
    let expired = tracker.expire(later, &|holder| holder == "first").unwrap();
    assert_eq!(
        expired
            .iter()
            .map(|unit| (unit.id, unit.state))
            .collect::<Vec<_>>(),
        vec![(id, State::Queued)]
    );
    let second = claimed(tracker.claim("second", TTL, later).unwrap());
    assert_eq!(second.unit.id, id);
    assert_eq!(second.attempt, 2);

    let before = unit(&tracker, id);
    let refused = tracker
        .finish(id, first.attempt, "done late", later)
        .unwrap_err();
    assert!(matches!(
        refused,
        Error::Stale {
            attempt: 1,
            current: 2,
            ..
        }
    ));
    assert_eq!(
        refused.to_string(),
        format!("unit {id}: attempt 1 no longer holds it (now at attempt 2, claimed)")
    );
    assert_eq!(unit(&tracker, id), before);
    assert_eq!(before.holder.as_deref(), Some("second"));

    let (_, transitions) = tracker.show(id).unwrap();
    let expired = &transitions[1];
    assert_eq!(
        (expired.event, expired.actor.as_str(), expired.note.as_str()),
        (Event::Expire, "tracker", "lease expired")
    );
}

#[test]
fn a_lapsed_lease_still_holds_until_its_claim_is_expired() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("lapsed", "", "unit", at(0)).unwrap();
    let claim = claimed(tracker.claim("lane", TTL, at(0)).unwrap());
    let woke = at(0) + SignedDuration::from_mins(54);
    let renewed = tracker.renew(id, claim.attempt, TTL, woke).unwrap();
    assert_eq!(
        (renewed.state, renewed.lease_until),
        (State::Claimed, Some(woke + TTL))
    );
    let done = tracker.finish(id, claim.attempt, "", woke).unwrap();
    assert_eq!(done.state, State::Done);
}

#[test]
fn expire_ends_only_a_lapsed_claim_whose_holder_is_gone() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    for title in ["asleep", "dead", "dead but in time"] {
        tracker.add(title, "", "unit", at(0)).unwrap();
    }
    claimed(tracker.claim("asleep", TTL, at(0)).unwrap());
    claimed(tracker.claim("dead", TTL, at(0)).unwrap());
    claimed(tracker.claim("dead", TTL * 10, at(0)).unwrap());
    let lapsed = at(0) + TTL * 2;
    let transitions = db.transition_count();
    let gone = |holder: &str| holder == "dead";
    let expired = tracker.expire(lapsed, &gone).unwrap();
    assert_eq!(
        expired
            .iter()
            .map(|unit| (unit.id, unit.state, unit.attempt))
            .collect::<Vec<_>>(),
        vec![(UnitId(2), State::Queued, 1)]
    );
    assert_eq!(db.transition_count(), transitions + 1);
    assert_eq!(unit(&tracker, UnitId(1)).state, State::Claimed);
    assert_eq!(unit(&tracker, UnitId(3)).state, State::Claimed);
    assert!(tracker.expire(lapsed, &gone).unwrap().is_empty());
}

#[test]
fn renew_extends_the_lease_for_the_holder() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("long", "", "unit", at(0)).unwrap();
    let claim = claimed(tracker.claim("lane", TTL, at(0)).unwrap());
    let renewed = tracker.renew(id, claim.attempt, TTL, at(50)).unwrap();
    assert_eq!(renewed.lease_until, Some(at(50) + TTL));
    assert_eq!(renewed.holder.as_deref(), Some("lane"));
    let done = tracker.finish(id, claim.attempt, "", at(100)).unwrap();
    assert_eq!(done.state, State::Done);
    assert_eq!((done.holder, done.lease_until), (None, None));
}

#[test]
fn a_lease_its_gone_lane_left_to_lapse_does_not_count_and_the_unit_goes_back() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store).with_max_attempts(1);
    let id = tracker.add("hard", "", "unit", at(0)).unwrap();
    claimed(tracker.claim("lane", TTL, at(0)).unwrap());
    let expired = tracker.expire(at(61), &|_| true).unwrap();
    assert_eq!(expired[0].state, State::Queued);
    assert_eq!(
        tracker::not_counted(store.sql().unwrap(), id, 1)
            .unwrap()
            .as_deref(),
        Some(tracker::LANE_GONE)
    );
    let mut tracker = Tracker::new(&mut store).with_max_attempts(1);
    let claim = claimed(tracker.claim("lane", TTL, at(61)).unwrap());
    assert_eq!(claim.attempt, 2);
    let stuck = tracker.release(id, 2, "a real failure", at(62)).unwrap();
    assert_eq!(
        stuck.state,
        State::Stuck,
        "the one attempt that judged the work was its last"
    );
}

#[test]
fn release_requeues_until_the_attempts_are_used_up_then_the_owner_decides() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    assert_eq!(tracker.max_attempts(), 3);
    let id = tracker.add("flaky", "", "unit", at(0)).unwrap();
    for attempt in 1..=2 {
        let claim = claimed(tracker.claim("lane", TTL, at(attempt)).unwrap());
        assert_eq!(claim.attempt, u32::try_from(attempt).unwrap());
        let released = tracker
            .release(id, claim.attempt, "tests fail", at(attempt))
            .unwrap();
        assert_eq!(released.state, State::Queued);
    }
    let claim = claimed(tracker.claim("lane", TTL, at(3)).unwrap());
    let stuck = tracker
        .release(id, claim.attempt, "tests fail", at(3))
        .unwrap();
    assert_eq!(stuck.state, State::Stuck);

    let transitions = db.transition_count();
    let dropped = tracker.drop_unit(id, "", at(4)).unwrap();
    assert_eq!(dropped.state, State::Dropped);
    let dropped_again = tracker.drop_unit(id, "", at(5)).unwrap_err();
    assert!(matches!(dropped_again, Error::Illegal(_)));
    assert_eq!(dropped_again.to_string(), "unit: cannot drop while dropped");
    assert_eq!(db.transition_count(), transitions + 1);
}

fn requeued_with_its_attempts_used_up(store: &mut Store) -> UnitId {
    let mut tracker = Tracker::new(store);
    let id = tracker.add("unlucky", "", "unit", at(0)).unwrap();
    for second in 1..=3 {
        let claim = claimed(tracker.claim("lane", TTL, at(second)).unwrap());
        tracker
            .release(id, claim.attempt, "tests fail", at(second))
            .unwrap();
    }
    assert_eq!(unit(&tracker, id).state, State::Stuck);
    tracker.requeue(id, "try again", at(4)).unwrap();
    id
}

#[test]
fn after_a_requeue_attempts_that_do_not_count_queue_the_unit_and_one_that_does_makes_it_stuck() {
    let db = Db::new();
    let mut store = db.store();
    let id = requeued_with_its_attempts_used_up(&mut store);
    for second in [5, 6] {
        let claim = claimed(
            Tracker::new(&mut store)
                .claim("lane", TTL, at(second))
                .unwrap(),
        );
        tracker::Runs::new(&mut store)
            .do_not_count(id, claim.attempt, "the provider was out", at(second))
            .unwrap();
        let released = Tracker::new(&mut store)
            .release(id, claim.attempt, "the provider was out", at(second))
            .unwrap();
        assert_eq!(released.state, State::Queued);
    }
    let mut tracker = Tracker::new(&mut store);
    let claim = claimed(tracker.claim("lane", TTL, at(7)).unwrap());
    let failed = tracker
        .release(id, claim.attempt, "tests fail", at(8))
        .unwrap();
    assert_eq!(failed.state, State::Stuck);
}

#[test]
fn after_a_requeue_a_lease_its_gone_lane_left_to_lapse_queues_the_unit_until_three_park_it() {
    let db = Db::new();
    let mut store = db.store();
    requeued_with_its_attempts_used_up(&mut store);
    let mut tracker = Tracker::new(&mut store);
    assert_eq!(lapse(&mut tracker, "lane", 100).state, State::Queued);
    assert_eq!(lapse(&mut tracker, "lane", 300).state, State::Queued);
    assert_eq!(lapse(&mut tracker, "lane", 500).state, State::Parked);
}

#[test]
fn requeue_returns_a_stuck_unit_and_drop_works_from_queued_and_stuck() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("stuck", "", "unit", at(0)).unwrap();
    let claim = claimed(tracker.claim("lane", TTL, at(0)).unwrap());
    let stuck = tracker
        .escalate(id, claim.attempt, "needs the owner", at(1))
        .unwrap();
    assert_eq!(stuck.state, State::Stuck);
    let queued = tracker.requeue(id, "try again", at(2)).unwrap();
    assert_eq!(queued.state, State::Queued);
    assert_eq!(
        tracker.drop_unit(id, "not needed", at(3)).unwrap().state,
        State::Dropped
    );

    let other = tracker.add("other", "", "unit", at(4)).unwrap();
    let claim = claimed(tracker.claim("lane", TTL, at(4)).unwrap());
    tracker.escalate(other, claim.attempt, "", at(5)).unwrap();
    assert_eq!(
        tracker.drop_unit(other, "", at(6)).unwrap().state,
        State::Dropped
    );
}

#[test]
fn a_unit_the_factory_sets_aside_and_queues_again_names_the_factory() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("try it", "", "unit", at(0)).unwrap();
    let parked = tracker.park_by_factory(id, "withdrawn", at(1)).unwrap();
    assert_eq!(parked.state, State::Parked);
    let queued = tracker.unpark_by_factory(id, "back", at(2)).unwrap();
    assert_eq!(queued.state, State::Queued);
    claimed(tracker.claim("lane", TTL, at(3)).unwrap());
    let refused = tracker.park_by_factory(id, "late", at(4)).unwrap_err();
    assert_eq!(refused.to_string(), "unit: cannot park while claimed");
    let moved = tracker.show(id).unwrap().1;
    let by_factory: Vec<&str> = moved
        .iter()
        .filter(|moved| moved.actor == tracker::FACTORY_ACTOR)
        .map(|moved| moved.note.as_str())
        .collect();
    assert_eq!(by_factory, ["withdrawn", "back"]);
}

#[test]
fn the_factory_drops_only_a_queued_unit_that_no_unit_still_going_needs() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let needed = tracker.add("needed", "", "unit", at(0)).unwrap();
    let needs_it = tracker.add("needs it", "", "unit", at(0)).unwrap();
    tracker.need(needs_it, &On::Unit(needed), at(0)).unwrap();
    let none = BTreeSet::new();
    let kept = tracker.drop_queued_by_factory(needed, &none, "closed", at(1));
    assert_eq!(kept.unwrap(), QueuedDrop::NeededBy([needs_it].into()));
    claimed(tracker.claim("lane", TTL, at(1)).unwrap());
    let kept = tracker.drop_queued_by_factory(needed, &[needs_it].into(), "closed", at(2));
    assert_eq!(kept.unwrap(), QueuedDrop::NotQueued(State::Claimed));
    tracker.release(needed, 1, "", at(3)).unwrap();
    tracker.drop_unit(needs_it, "", at(4)).unwrap();
    let dropped = tracker.drop_queued_by_factory(needed, &none, "closed", at(5));
    assert!(matches!(dropped.unwrap(), QueuedDrop::Dropped(_)));
    assert_eq!(tracker.show(needed).unwrap().0.state, State::Dropped);
}

#[test]
fn a_requeue_says_whether_the_factory_or_the_owner_made_it() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("stuck", "", "unit", at(0)).unwrap();
    let refused = tracker.requeue_by_factory(id, "", at(0)).unwrap_err();
    assert_eq!(refused.to_string(), "unit: cannot requeue while queued");
    claimed(tracker.claim("lane", TTL, at(1)).unwrap());
    tracker.escalate(id, 1, "", at(1)).unwrap();
    tracker.requeue_by_factory(id, "passed", at(2)).unwrap();
    claimed(tracker.claim("lane", TTL, at(3)).unwrap());
    tracker.escalate(id, 2, "", at(3)).unwrap();
    tracker.requeue(id, "looked", at(4)).unwrap();
    let requeues: Vec<(String, String)> = tracker
        .show(id)
        .unwrap()
        .1
        .into_iter()
        .filter(|moved| moved.event == Event::Requeue)
        .map(|moved| (moved.actor, moved.note))
        .collect();
    assert_eq!(
        requeues,
        [
            (tracker::FACTORY_ACTOR.to_owned(), "passed".to_owned()),
            (tracker::OWNER_ACTOR.to_owned(), "looked".to_owned()),
        ]
    );
}

#[test]
fn illegal_owner_verbs_leave_no_trace() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let queued = tracker.add("queued", "", "unit", at(0)).unwrap();
    let busy = tracker.add("busy", "", "unit", at(0)).unwrap();
    tracker.drop_unit(queued, "", at(0)).unwrap();
    let queued = tracker.add("queued again", "", "unit", at(0)).unwrap();
    claimed(tracker.claim("lane", TTL, at(0)).unwrap());
    let transitions = db.transition_count();

    let requeue_queued = tracker.requeue(queued, "", at(1)).unwrap_err();
    assert_eq!(
        requeue_queued.to_string(),
        format!(
            "unit {queued} is queued, so it was not requeued and nothing was changed: it is in the queue already. `tracker note {queued} TEXT` keeps a note for its next attempt, and `tracker prioritize {queued}` moves it in the queue"
        )
    );
    let requeue_claimed = tracker.requeue_by_factory(busy, "", at(1)).unwrap_err();
    let note_claimed = tracker.note(busy, "looked at it", at(1)).unwrap_err();
    assert_eq!(note_claimed.to_string(), "unit: cannot note while claimed");
    assert!(
        matches!(requeue_claimed, Error::Illegal(_)),
        "{requeue_claimed:?}"
    );
    assert_eq!(db.transition_count(), transitions);
    assert_eq!(unit(&tracker, busy).state, State::Claimed);
}

#[test]
fn an_unknown_unit_is_no_such_unit() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    assert!(matches!(
        tracker.requeue(UnitId(9), "", at(0)),
        Err(Error::NoSuchUnit(UnitId(9)))
    ));
    assert!(matches!(
        tracker.finish(UnitId(9), 1, "", at(0)),
        Err(Error::NoSuchUnit(UnitId(9)))
    ));
    assert!(matches!(
        tracker.show(UnitId(9)),
        Err(Error::NoSuchUnit(UnitId(9)))
    ));
}

#[test]
fn a_unit_needs_a_title() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    assert!(matches!(
        tracker.add("", "", "unit", at(0)),
        Err(Error::EmptyTitle)
    ));
}

#[test]
fn show_returns_the_transitions_in_order_with_actor_and_note() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("story", "the body", "unit", at(0)).unwrap();
    let claim = claimed(tracker.claim("lane-1", TTL, at(1)).unwrap());
    tracker
        .release(id, claim.attempt, "blocked", at(2))
        .unwrap();
    let claim = claimed(tracker.claim("lane-2", TTL, at(3)).unwrap());
    tracker.finish(id, claim.attempt, "merged", at(4)).unwrap();

    let (unit, transitions) = tracker.show(id).unwrap();
    assert_eq!(unit.body, "the body");
    assert_eq!(unit.state, State::Done);
    let seen: Vec<(Event, State, u32, &str, &str, Timestamp)> = transitions
        .iter()
        .map(|t| {
            (
                t.event,
                t.to,
                t.attempt,
                t.actor.as_str(),
                t.note.as_str(),
                t.at,
            )
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            (Event::Claim, State::Claimed, 1, "lane-1", "", at(1)),
            (Event::Release, State::Queued, 1, "lane-1", "blocked", at(2)),
            (Event::Claim, State::Claimed, 2, "lane-2", "", at(3)),
            (Event::Finish, State::Done, 2, "lane-2", "merged", at(4)),
        ]
    );
}

#[test]
fn list_filters_by_state() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let first = tracker.add("first", "", "unit", at(0)).unwrap();
    let second = tracker.add("second", "", "unit", at(0)).unwrap();
    claimed(tracker.claim("lane", TTL, at(1)).unwrap());
    let ids = |units: Vec<Unit>| units.into_iter().map(|t| t.id).collect::<Vec<_>>();
    assert_eq!(ids(tracker.list(None).unwrap()), vec![first, second]);
    assert_eq!(
        ids(tracker.list(Some(State::Queued)).unwrap()),
        vec![second]
    );
    assert_eq!(
        ids(tracker.list(Some(State::Claimed)).unwrap()),
        vec![first]
    );
}

#[test]
fn a_hand_corrupted_state_fails_to_load_with_a_typed_error() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("victim", "", "unit", at(0)).unwrap();
    db.raw()
        .execute("UPDATE unit SET state = 'lost' WHERE id = ?1", [id.0])
        .unwrap();
    let error = tracker.show(id).unwrap_err();
    assert!(
        matches!(&error, Error::Corrupt { column: "state", value, .. } if value == "lost"),
        "{error:?}"
    );
    assert!(matches!(tracker.list(None), Err(Error::Corrupt { .. })));
}

#[test]
fn a_newer_schema_is_refused() {
    let db = Db::new();
    drop(db.store());
    let newer = store::SCHEMA_VERSION + 1;
    db.raw().pragma_update(None, "user_version", newer).unwrap();
    let refused = Store::open(&db.path, Uuid::from_u128(1)).err().unwrap();
    assert!(
        matches!(
            refused,
            store::Error::SchemaTooNew { found, supported, .. }
                if found == newer && supported == store::SCHEMA_VERSION
        ),
        "{refused:?}"
    );
}

#[test]
fn park_sets_a_queued_or_stuck_unit_aside_and_claim_skips_it() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let first = tracker.add("first", "", "unit", at(0)).unwrap();
    let second = tracker.add("second", "", "unit", at(0)).unwrap();
    let third = tracker.add("third", "", "unit", at(0)).unwrap();
    let parked = tracker.park(first, "later", at(1)).unwrap();
    assert_eq!(parked.state, State::Parked);

    let claim = claimed(tracker.claim("lane", TTL, at(2)).unwrap());
    assert_eq!(claim.unit.id, second);
    tracker
        .escalate(second, claim.attempt, "needs the owner", at(3))
        .unwrap();
    assert_eq!(
        tracker.park(second, "not now", at(4)).unwrap().state,
        State::Parked
    );

    let claim = claimed(tracker.claim("lane", TTL, at(5)).unwrap());
    assert_eq!(claim.unit.id, third);
    tracker.finish(third, claim.attempt, "", at(6)).unwrap();
    assert_eq!(tracker.claim("lane", TTL, at(7)).unwrap(), Err(Wait::Empty));

    let (_, transitions) = tracker.show(first).unwrap();
    let park = transitions.last().unwrap();
    assert_eq!(
        (park.event, park.actor.as_str(), park.note.as_str()),
        (Event::Park, "owner", "later")
    );
}

#[test]
fn unpark_queues_the_unit_again_and_claims_go_in_id_order() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let first = tracker.add("first", "", "unit", at(0)).unwrap();
    let second = tracker.add("second", "", "unit", at(0)).unwrap();
    tracker.park(first, "", at(1)).unwrap();
    let unparked = tracker.unpark(first, "now", at(2)).unwrap();
    assert_eq!(unparked.state, State::Queued);
    assert_eq!(unparked.attempt, 0);
    let order: Vec<UnitId> = (0..2)
        .map(|_| claimed(tracker.claim("lane", TTL, at(3)).unwrap()).unit.id)
        .collect();
    assert_eq!(order, vec![first, second]);
}

#[test]
fn parking_a_done_unit_or_a_claimed_one_by_the_factory_is_illegal_and_leaves_no_trace() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let busy = tracker.add("busy", "", "unit", at(0)).unwrap();
    let claim = claimed(tracker.claim("lane", TTL, at(0)).unwrap());
    let transitions = db.transition_count();
    let refused = tracker.park_by_factory(busy, "", at(1)).unwrap_err();
    assert!(matches!(refused, Error::Illegal(_)), "{refused:?}");
    assert_eq!(refused.to_string(), "unit: cannot park while claimed");
    assert_eq!(db.transition_count(), transitions);

    tracker.finish(busy, claim.attempt, "", at(2)).unwrap();
    let transitions = db.transition_count();
    let refused = tracker.park(busy, "", at(3)).unwrap_err();
    assert!(matches!(refused, Error::Illegal(_)), "{refused:?}");
    assert_eq!(refused.to_string(), "unit: cannot park while done");
    let refused = tracker.unpark(busy, "", at(3)).unwrap_err();
    assert_eq!(refused.to_string(), "unit: cannot unpark while done");
    assert_eq!(db.transition_count(), transitions);
    assert_eq!(unit(&tracker, busy).state, State::Done);
}

#[test]
fn a_parked_unit_can_be_dropped() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("maybe never", "", "unit", at(0)).unwrap();
    tracker.park(id, "", at(1)).unwrap();
    assert_eq!(
        tracker.drop_unit(id, "never", at(2)).unwrap().state,
        State::Dropped
    );
    assert!(matches!(
        tracker.unpark(id, "", at(3)),
        Err(Error::Illegal(_))
    ));
}

#[test]
fn a_unit_keeps_its_kind_and_needs_one() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let review = tracker.add("look it over", "", "review", at(0)).unwrap();
    assert_eq!(unit(&tracker, review).kind, "review");
    assert_eq!(tracker.list(None).unwrap()[0].kind, "review");
    assert!(matches!(
        tracker.add("no kind", "", "", at(0)),
        Err(Error::EmptyKind)
    ));
    let defaulted: String = db
        .raw()
        .query_row(
            "INSERT INTO unit (title, state, created_at) VALUES ('raw', 'queued', 0) RETURNING kind",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(defaulted, "unit");
}

#[test]
fn the_fence_passes_only_the_live_claim_inside_another_crates_change() {
    let db = Db::new();
    let mut store = db.store();
    let id = Tracker::new(&mut store)
        .add("fenced", "", "unit", at(0))
        .unwrap();
    let first = claimed(Tracker::new(&mut store).claim("a", TTL, at(1)).unwrap());
    let change = store.change().unwrap();
    let held = tracker::fence(change.sql(), id, first.attempt).unwrap();
    assert_eq!((held.attempt, held.holder.as_deref()), (1, Some("a")));
    assert!(matches!(
        tracker::fence(change.sql(), id, 2),
        Err(Error::Stale {
            attempt: 2,
            current: 1,
            ..
        })
    ));
    drop(change);
    Tracker::new(&mut store).expire(at(100), &|_| true).unwrap();
    let second = claimed(Tracker::new(&mut store).claim("b", TTL, at(100)).unwrap());
    assert_eq!(second.attempt, 2);
    let change = store.change().unwrap();
    assert!(matches!(
        tracker::fence(change.sql(), id, first.attempt),
        Err(Error::Stale {
            attempt: 1,
            current: 2,
            state: State::Claimed,
            ..
        })
    ));
    assert!(tracker::fence(change.sql(), id, 2).is_ok());
    assert!(matches!(
        tracker::fence(change.sql(), UnitId(99), 1),
        Err(Error::NoSuchUnit(UnitId(99)))
    ));
}

#[test]
fn held_by_lists_every_claim_a_holder_still_has_however_long_its_lease_lapsed() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    for title in ["one", "two", "three"] {
        tracker.add(title, "", "unit", at(0)).unwrap();
    }
    let first = claimed(tracker.claim("lane", TTL, at(0)).unwrap());
    claimed(tracker.claim("other", TTL, at(0)).unwrap());
    let third = claimed(
        tracker
            .claim("lane", SignedDuration::from_secs(120), at(0))
            .unwrap(),
    );
    assert_eq!(
        tracker.held_by("lane").unwrap(),
        vec![first.clone(), third.clone()]
    );
    tracker.expire(at(60), &|_| false).unwrap();
    assert_eq!(tracker.held_by("lane").unwrap(), vec![first, third.clone()]);
    tracker.expire(at(60), &|_| true).unwrap();
    assert_eq!(tracker.held_by("lane").unwrap(), vec![third]);
    assert!(tracker.held_by("nobody").unwrap().is_empty());
}

#[test]
fn lanes_racing_on_their_own_connections_never_claim_one_unit_twice() {
    let db = Db::new();
    let units = 40;
    {
        let mut store = db.store();
        let mut tracker = Tracker::new(&mut store);
        for n in 0..units {
            tracker.add(&format!("unit {n}"), "", "fix", at(0)).unwrap();
        }
    }
    let lanes: Vec<_> = (0..8)
        .map(|lane| {
            let path = db.path.clone();
            std::thread::spawn(move || {
                let mut store = Store::open(&path, Uuid::from_u128(1)).unwrap();
                let mut tracker = Tracker::new(&mut store);
                let mut won = Vec::new();
                while let Ok(claim) = tracker.claim(&format!("lane-{lane}"), TTL, at(1)).unwrap() {
                    won.push(claim.unit.id);
                }
                won
            })
        })
        .collect();
    let mut won: Vec<UnitId> = lanes
        .into_iter()
        .flat_map(|lane| lane.join().unwrap())
        .collect();
    won.sort();
    let before = won.len();
    won.dedup();
    assert_eq!(before, won.len(), "a unit was claimed by two lanes");
    assert_eq!(won.len(), units);
}

fn lapse(tracker: &mut Tracker<'_>, lane: &str, minute: i64) -> Unit {
    claimed(tracker.claim(lane, TTL, at(minute)).unwrap());
    tracker
        .expire(at(minute) + TTL * 2, &|_| true)
        .unwrap()
        .pop()
        .unwrap()
}

#[test]
fn three_lapsed_leases_in_a_row_park_the_unit_with_a_reason_that_names_them() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store).with_max_attempts(1);
    let id = tracker.add("kills its lane", "", "unit", at(0)).unwrap();
    assert_eq!(lapse(&mut tracker, "lane-1", 0).state, State::Queued);
    assert_eq!(lapse(&mut tracker, "lane-2", 100).state, State::Queued);
    let parked = lapse(&mut tracker, "lane-1", 200);
    assert_eq!((parked.id, parked.state), (id, State::Parked));
    let (_, transitions) = tracker.show(id).unwrap();
    let last = transitions.last().unwrap();
    assert_eq!((last.event, last.actor.as_str()), (Event::Park, "tracker"));
    assert!(
        last.note.contains(
            "3 attempts in a row whose leases lapsed with their lane gone, and no judged attempt between them (attempt 1 held by lane-1, attempt 2 held by lane-2, attempt 3 held by lane-1)"
        ),
        "{}",
        last.note
    );
    tracker.unpark(id, "", at(300)).unwrap();
    assert_eq!(
        lapse(&mut tracker, "lane-1", 400).state,
        State::Queued,
        "the owner's unpark starts the count again"
    );
}

#[test]
fn a_judged_attempt_between_lapses_starts_the_count_again() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("flaky lanes", "", "unit", at(0)).unwrap();
    lapse(&mut tracker, "lane-1", 0);
    lapse(&mut tracker, "lane-1", 100);
    let claim = claimed(tracker.claim("lane-1", TTL, at(200)).unwrap());
    tracker
        .release(id, claim.attempt, "a real failure", at(201))
        .unwrap();
    assert_eq!(lapse(&mut tracker, "lane-1", 300).state, State::Queued);
    assert_eq!(lapse(&mut tracker, "lane-1", 400).state, State::Queued);
    assert_eq!(lapse(&mut tracker, "lane-1", 500).state, State::Parked);
}

#[test]
fn an_attempt_stopped_for_usage_between_lapses_neither_breaks_the_row_nor_adds_to_it() {
    let db = Db::new();
    let mut store = db.store();
    let id = Tracker::new(&mut store)
        .add("kills its lane", "", "unit", at(0))
        .unwrap();
    lapse(&mut Tracker::new(&mut store), "lane-1", 0);
    lapse(&mut Tracker::new(&mut store), "lane-1", 100);
    let claim = claimed(
        Tracker::new(&mut store)
            .claim("lane-1", TTL, at(200))
            .unwrap(),
    );
    tracker::Runs::new(&mut store)
        .do_not_count(
            id,
            claim.attempt,
            "the plan's usage limit ended its session",
            at(201),
        )
        .unwrap();
    let released = Tracker::new(&mut store)
        .release(id, claim.attempt, "called off", at(202))
        .unwrap();
    assert_eq!(released.state, State::Queued);
    let parked = lapse(&mut Tracker::new(&mut store), "lane-1", 300);
    assert_eq!(parked.state, State::Parked);
    let (_, transitions) = Tracker::new(&mut store).show(id).unwrap();
    let note = &transitions.last().unwrap().note;
    assert!(
        note.contains(
            "(attempt 1 held by lane-1, attempt 2 held by lane-1, attempt 4 held by lane-1)"
        ),
        "{note}"
    );
}

#[test]
fn a_requeue_starts_the_count_of_lapses_again() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store).with_max_attempts(3);
    let id = tracker.add("kills its lane", "", "unit", at(0)).unwrap();
    lapse(&mut tracker, "lane-1", 0);
    lapse(&mut tracker, "lane-1", 100);
    let claim = claimed(tracker.claim("lane-1", TTL, at(200)).unwrap());
    drop(tracker);
    tracker::Runs::new(&mut store)
        .do_not_count(id, claim.attempt, "the keeper stopped it", at(201))
        .unwrap();
    let mut tracker = Tracker::new(&mut store).with_max_attempts(3);
    tracker
        .escalate(id, claim.attempt, "the owner should look", at(201))
        .unwrap();
    tracker.requeue(id, "", at(202)).unwrap();
    assert_eq!(lapse(&mut tracker, "lane-1", 300).state, State::Queued);
    assert_eq!(lapse(&mut tracker, "lane-1", 400).state, State::Queued);
    assert_eq!(lapse(&mut tracker, "lane-1", 500).state, State::Parked);
}

#[test]
fn a_unit_is_named_by_its_id_or_by_its_key_and_a_dropped_one_gives_way() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let new = NewUnit {
        title: "a",
        kind: "issue",
        ..NewUnit::default()
    };
    let first = tracker.ensure("issue#7", &new, at(0)).unwrap().id();
    tracker.drop_unit(first, "", at(1)).unwrap();
    let named =
        |tracker: &Tracker<'_>, text: &str| tracker.unit_named(text).unwrap().map(|unit| unit.id);
    assert_eq!(named(&tracker, "issue#7"), Some(first));
    let second = tracker.ensure("issue#7", &new, at(2)).unwrap().id();
    assert_ne!(first, second);
    assert_eq!(named(&tracker, "issue#7"), Some(second));
    assert_eq!(named(&tracker, &first.to_string()), Some(first));
    assert_eq!(named(&tracker, "issue#8"), None);
    assert_eq!(named(&tracker, "99"), None);
}

type Settles = fn(&mut Tracker<'_>, UnitId) -> Result<Unit, Error>;

#[test]
fn a_called_off_unit_keeps_its_holder_until_its_attempt_ends_and_that_attempt_does_not_count() {
    let ways: [(&str, Settles); 4] = [
        ("release", |tracker, id| tracker.release(id, 1, "x", at(3))),
        ("escalate", |tracker, id| {
            tracker.escalate(id, 1, "x", at(3))
        }),
        ("set aside", |tracker, id| {
            tracker.set_aside(id, 1, "x", at(3))
        }),
        ("let go", |tracker, id| tracker.let_go(id, 1, "x", at(3))),
    ];
    for (way, settles) in ways {
        for ends in [State::Parked, State::Dropped, State::Queued] {
            let db = Db::new();
            let mut store = db.store();
            let mut tracker = Tracker::new(&mut store);
            let id = tracker.add("busy", "", "unit", at(0)).unwrap();
            claimed(tracker.claim("lane", TTL, at(0)).unwrap());
            let called_off = match ends {
                State::Dropped => tracker.drop_unit(id, "wrong", at(1)),
                State::Queued => tracker.requeue(id, "wrong", at(1)),
                _ => tracker.park(id, "wrong", at(1)),
            }
            .unwrap();
            assert_eq!(called_off.holder.as_deref(), Some("lane"));
            assert_eq!(tracker.held_by("lane").unwrap().len(), 1);
            let renewed = tracker.renew(id, 1, TTL, at(2)).unwrap();
            assert_eq!(renewed.state, called_off.state);
            assert_eq!(renewed.lease_until, Some(at(62)));
            let ended = settles(&mut tracker, id).unwrap();
            assert_eq!((ended.state, ended.holder), (ends, None), "{way}");
            let counted = tracker::counted_attempts(&db.raw(), id, 1).unwrap();
            assert_eq!(counted, 0, "{way} to {ends}");
        }
    }
}

#[test]
fn a_called_off_unit_that_finishes_is_done_and_one_parking_can_still_be_dropped() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("busy", "", "unit", at(0)).unwrap();
    claimed(tracker.claim("lane", TTL, at(0)).unwrap());
    tracker.park(id, "wrong", at(1)).unwrap();
    assert_eq!(
        tracker.drop_unit(id, "", at(2)).unwrap().state,
        State::Dropping
    );
    assert_eq!(tracker.finish(id, 1, "", at(3)).unwrap().state, State::Done);
    assert_eq!(tracker::counted_attempts(&db.raw(), id, 1).unwrap(), 1);
}

#[test]
fn a_called_off_unit_is_neither_handed_to_a_lander_nor_suspended() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("busy", "", "unit", at(0)).unwrap();
    claimed(tracker.claim("lane", TTL, at(0)).unwrap());
    tracker.park(id, "wrong", at(1)).unwrap();
    let hand_off = tracker::HandOff {
        commit: String::from("c"),
        base: String::from("b"),
        checked: serde_json::json!({}),
        checks: serde_json::json!([]),
        scope: None,
    };
    let handed = tracker.hand_off(id, 1, &hand_off, at(2)).unwrap_err();
    let suspended = tracker.suspend(id, 1, "", at(2)).unwrap_err();
    for refused in [handed, suspended] {
        assert!(matches!(refused, Error::CalledOff { .. }), "{refused:?}");
        assert!(
            refused
                .to_string()
                .contains("the operator asked to park it: wrong"),
            "{refused}"
        );
    }
    assert_eq!(unit(&tracker, id).state, State::Parking);
    tracker.drop_unit(id, "", at(3)).unwrap();
    assert_eq!(
        tracker::called_off(&db.raw(), id, 1).unwrap().as_deref(),
        Some("the operator asked to drop it")
    );
}

#[test]
fn a_unit_requeued_at_work_is_claimed_first_among_its_priority_and_only_that_once() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let add = |tracker: &mut Tracker<'_>, title: &str| tracker.add(title, "", "unit", at(0));
    let first = add(&mut tracker, "first").unwrap();
    let busy = add(&mut tracker, "busy").unwrap();
    let urgent = add(&mut tracker, "urgent").unwrap();
    tracker.prioritize(busy, 1, at(0)).unwrap();
    assert_eq!(
        claimed(tracker.claim("lane", TTL, at(1)).unwrap()).unit.id,
        busy
    );
    tracker.prioritize(busy, 0, at(1)).unwrap();
    tracker.requeue(busy, "look at the parser", at(2)).unwrap();
    let queued = tracker.release(busy, 1, "stopped", at(3)).unwrap();
    assert_eq!(queued, unit(&tracker, busy));
    let noted = tracker.note(busy, "and at the printer", at(4)).unwrap();
    assert!(noted.requeued_at_work);
    assert_eq!(noted, unit(&tracker, busy));
    tracker.prioritize(urgent, 1, at(4)).unwrap();
    let listed: Vec<UnitId> = tracker
        .list(Some(State::Queued))
        .unwrap()
        .iter()
        .map(|unit| unit.id)
        .collect();
    assert_eq!(listed, [urgent, busy, first]);
    for (attempt, next) in [(1, urgent), (2, busy)] {
        let claim = claimed(tracker.claim("lane", TTL, at(5)).unwrap());
        assert_eq!((claim.unit.id, claim.attempt), (next, attempt));
        assert!(!claim.unit.requeued_at_work);
    }
    tracker.release(busy, 2, "tired", at(6)).unwrap();
    assert_eq!(
        claimed(tracker.claim("lane", TTL, at(7)).unwrap()).unit.id,
        first,
        "a release after that puts it back in its own place"
    );
}

#[test]
fn a_unit_requeued_at_work_can_still_be_parked_or_dropped_and_a_lost_one_is_dropped() {
    type Ends = fn(&mut Tracker<'_>, UnitId) -> Result<Unit, Error>;
    let ways: [(Ends, State); 3] = [
        (|tracker, id| tracker.park(id, "", at(3)), State::Parked),
        (
            |tracker, id| tracker.drop_unit(id, "", at(3)),
            State::Dropped,
        ),
        (
            |tracker, id| tracker.lose(id, 1, "its issue was closed", at(3)),
            State::Dropped,
        ),
    ];
    for (asked, end) in ways {
        let db = Db::new();
        let mut store = db.store();
        let mut tracker = Tracker::new(&mut store);
        let id = tracker.add("busy", "", "unit", at(0)).unwrap();
        claimed(tracker.claim("lane", TTL, at(1)).unwrap());
        tracker.requeue(id, "again", at(2)).unwrap();
        if asked(&mut tracker, id).unwrap().state != end {
            tracker.release(id, 1, "stopped", at(4)).unwrap();
        }
        assert_eq!(unit(&tracker, id).state, end);
    }
}

#[test]
fn a_requeue_that_does_not_fit_changes_nothing_and_names_the_command_that_does() {
    type Brings = fn(&mut Tracker<'_>, UnitId);
    fn hands_off(tracker: &mut Tracker<'_>, id: UnitId) {
        claimed(tracker.claim("lane", TTL, at(1)).unwrap());
        let hand_off = tracker::HandOff {
            commit: String::from("c"),
            base: String::from("b"),
            checked: serde_json::json!({}),
            checks: serde_json::json!([]),
            scope: None,
        };
        tracker.hand_off(id, 1, &hand_off, at(2)).unwrap();
    }
    fn lands(tracker: &mut Tracker<'_>, id: UnitId) {
        hands_off(tracker, id);
        let taken = tracker.take(at(3), None, &tracker::LanderTakes::Every);
        assert!(taken.unwrap().is_some());
    }
    let cases: [(Brings, State, &str); 9] = [
        (|_, _| {}, State::Queued, "tracker note 1 TEXT"),
        (hands_off, State::ReadyToLand, "tracker park 1"),
        (lands, State::Landing, "tracker recall 1"),
        (
            |tracker, id| {
                lands(tracker, id);
                tracker.recall(id, "", at(4)).unwrap();
            },
            State::Recalling,
            "tracker unpark 1",
        ),
        (
            |tracker, id| {
                claimed(tracker.claim("lane", TTL, at(1)).unwrap());
                tracker.suspend(id, 1, "", at(2)).unwrap();
            },
            State::Waiting,
            "tracker park 1",
        ),
        (
            |tracker, id| {
                claimed(tracker.claim("lane", TTL, at(1)).unwrap());
                tracker.requeue(id, "", at(2)).unwrap();
            },
            State::Requeueing,
            "requeued already",
        ),
        (
            |tracker, id| drop(tracker.park(id, "", at(1)).unwrap()),
            State::Parked,
            "tracker unpark 1",
        ),
        (
            |tracker, id| {
                claimed(tracker.claim("lane", TTL, at(1)).unwrap());
                tracker.finish(id, 1, "", at(2)).unwrap();
            },
            State::Done,
            "tracker undo 1",
        ),
        (
            |tracker, id| drop(tracker.drop_unit(id, "", at(1)).unwrap()),
            State::Dropped,
            "tracker add --like 1",
        ),
    ];
    for (brings, state, names) in cases {
        let db = Db::new();
        let mut store = db.store();
        let mut tracker = Tracker::new(&mut store);
        let id = tracker.add("busy", "", "unit", at(0)).unwrap();
        brings(&mut tracker, id);
        let before = tracker.show(id).unwrap();
        assert_eq!(before.0.state, state);
        let refused = tracker.requeue(id, "again", at(5)).unwrap_err();
        assert!(
            matches!(refused, Error::NotRequeued { state: found, .. } if found == state),
            "{refused:?}"
        );
        assert!(refused.to_string().contains(names), "{refused}");
        assert_eq!(tracker.show(id).unwrap(), before);
    }
}

fn fails(store: &mut Store, id: UnitId, second: i64) -> State {
    let mut tracker = Tracker::new(store);
    let claim = claimed(tracker.claim("lane", TTL, at(second)).unwrap());
    tracker
        .release(id, claim.attempt, "it failed", at(second))
        .unwrap()
        .state
}

fn gives(store: &mut Store, id: UnitId, attempts: u32, second: i64) {
    Tracker::new(store)
        .requeue_with_attempts(id, NonZeroU32::new(attempts).unwrap(), "", at(second))
        .unwrap();
}

fn left(store: &mut Store, id: UnitId) -> AttemptsLeft {
    let unit = unit(&Tracker::new(store), id);
    AttemptsLeft::of(store.sql().unwrap(), &unit, Some(3))
        .unwrap()
        .unwrap()
}

#[test]
fn a_unit_requeued_with_three_attempts_is_stuck_after_the_third_and_a_plain_requeue_gives_one() {
    let db = Db::new();
    let mut store = db.store();
    let id = requeued_with_its_attempts_used_up(&mut store);
    assert_eq!(left(&mut store, id).left, Some(1));
    assert_eq!(fails(&mut store, id, 5), State::Stuck);
    let before = left(&mut store, id);
    assert_eq!((before.left, before.counted), (Some(0), 4));
    assert_eq!(
        (before.counted_since, before.since),
        (CountedSince::Added, at(0))
    );

    gives(&mut store, id, 3, 6);
    let given = left(&mut store, id);
    assert_eq!((given.left, given.counted), (Some(3), 0));
    assert_eq!(
        (given.counted_since, given.since),
        (CountedSince::Requeued, at(6))
    );
    assert_eq!(fails(&mut store, id, 7), State::Queued);
    assert_eq!(fails(&mut store, id, 8), State::Queued);
    assert_eq!(left(&mut store, id).left, Some(1));
    assert_eq!(fails(&mut store, id, 9), State::Stuck);

    Tracker::new(&mut store).requeue(id, "", at(10)).unwrap();
    assert_eq!(left(&mut store, id).left, Some(1));
    assert_eq!(fails(&mut store, id, 11), State::Stuck);
    assert_eq!(
        tracker::counted_attempts(&db.raw(), id, 8).unwrap(),
        8,
        "every attempt still counts for the unit's history"
    );
    let given: Vec<Option<u32>> = Tracker::new(&mut store)
        .show(id)
        .unwrap()
        .1
        .into_iter()
        .filter(|moved| moved.event == Event::Requeue)
        .map(|moved| moved.attempts.map(NonZeroU32::get))
        .collect();
    assert_eq!(given, [None, Some(3), None]);
}

#[test]
fn a_second_number_of_attempts_replaces_what_the_first_left() {
    let db = Db::new();
    let mut store = db.store();
    let id = requeued_with_its_attempts_used_up(&mut store);
    assert_eq!(fails(&mut store, id, 5), State::Stuck);
    gives(&mut store, id, 3, 6);
    let mut tracker = Tracker::new(&mut store);
    let claim = claimed(tracker.claim("lane", TTL, at(7)).unwrap());
    tracker.escalate(id, claim.attempt, "", at(7)).unwrap();
    gives(&mut store, id, 2, 8);
    assert_eq!(left(&mut store, id).left, Some(2));
    assert_eq!(fails(&mut store, id, 9), State::Queued);
    assert_eq!(fails(&mut store, id, 10), State::Stuck);
}

#[test]
fn attempts_not_counted_take_nothing_from_a_number_above_the_factorys_limit() {
    let db = Db::new();
    let mut store = db.store();
    let id = requeued_with_its_attempts_used_up(&mut store);
    let not_counted = |store: &mut Store, second| {
        let claim = claimed(Tracker::new(store).claim("lane", TTL, at(second)).unwrap());
        tracker::Runs::new(store)
            .do_not_count(id, claim.attempt, "the disk was full", at(second))
            .unwrap();
        claim.attempt
    };
    let earlier = not_counted(&mut store, 5);
    Tracker::new(&mut store)
        .escalate(id, earlier, "", at(5))
        .unwrap();
    gives(&mut store, id, 5, 6);
    let later = not_counted(&mut store, 7);
    Tracker::new(&mut store)
        .release(id, later, "", at(7))
        .unwrap();
    assert_eq!(left(&mut store, id).left, Some(5));
    for second in 8..12 {
        assert_eq!(fails(&mut store, id, second), State::Queued);
    }
    let claim = claimed(Tracker::new(&mut store).claim("lane", TTL, at(12)).unwrap());
    let last = left(&mut store, id);
    assert!(last.one_is_under_way);
    assert_eq!(last.left, Some(0));
    let ended = Tracker::new(&mut store)
        .release(id, claim.attempt, "", at(12))
        .unwrap();
    assert_eq!(ended.state, State::Stuck);
    for attempt in [earlier, later] {
        assert_eq!(
            tracker::not_counted(&db.raw(), id, attempt)
                .unwrap()
                .as_deref(),
            Some("the disk was full")
        );
    }
}
