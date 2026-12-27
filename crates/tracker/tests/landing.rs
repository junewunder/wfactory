#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use machines::unit::{Event, State};
use serde_json::json;
use store::Store;
use tracker::{
    CandidateId, Cause, Claim, Error, HandOff, LanderTakes, NewQueueCap, QueueCap, QueueHeld, Runs,
    Tracker, Unit, UnitId, Up, Wait,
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
}

fn hand_off_of(commit: &str) -> HandOff {
    HandOff {
        commit: commit.to_owned(),
        base: String::from("base"),
        checked: json!({ "commit": commit, "checks": ["gate"] }),
        checks: json!([{ "name": "suite" }]),
        scope: None,
    }
}

fn claim(tracker: &mut Tracker<'_>, second: i64) -> Claim {
    match tracker.claim("lane", TTL, at(second)).unwrap() {
        Ok(claim) => claim,
        Err(wait) => panic!("nothing to claim: {wait}"),
    }
}

fn handed(tracker: &mut Tracker<'_>, title: &str, second: i64) -> (UnitId, CandidateId) {
    let id = tracker.add(title, "", "unit", at(second)).unwrap();
    let claim = claim(tracker, second);
    assert_eq!(claim.unit.id, id);
    let (unit, candidate) = tracker
        .hand_off(
            id,
            claim.attempt,
            &hand_off_of(&format!("{title}-1")),
            at(second),
        )
        .unwrap();
    assert_eq!(unit.state, State::ReadyToLand);
    (id, candidate)
}

fn unit(tracker: &Tracker<'_>, id: UnitId) -> Unit {
    tracker.show(id).unwrap().0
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
fn a_hand_off_records_the_candidate_and_lets_go_of_the_claim() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (id, candidate) = handed(&mut tracker, "a", 0);
    let shown = unit(&tracker, id);
    assert_eq!(
        (shown.holder, shown.lease_until, shown.candidate),
        (None, None, Some(candidate))
    );
    let candidates = tracker.candidates(id).unwrap();
    assert_eq!(candidates.len(), 1);
    let recorded = &candidates[0];
    assert_eq!(
        (
            recorded.attempt,
            recorded.commit.as_str(),
            recorded.base.as_str()
        ),
        (1, "a-1", "base")
    );
    assert_eq!(recorded.checks, json!([{ "name": "suite" }]));
    assert_eq!(
        (&recorded.refusal, &recorded.landed, recorded.steps_from),
        (&None, &None, None)
    );
    let (_, transitions) = tracker.show(id).unwrap();
    assert_eq!(transitions.last().unwrap().note, "candidate 1 at a-1");
}

#[test]
fn a_hand_off_is_fenced_by_the_attempt_like_any_claim_write() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("a", "", "unit", at(0)).unwrap();
    let first = claim(&mut tracker, 0);
    tracker.expire(at(61), &|_| true).unwrap();
    let second = claim(&mut tracker, 61);
    let stale = tracker.hand_off(id, first.attempt, &hand_off_of("c"), at(62));
    assert!(matches!(stale, Err(Error::Stale { .. })), "{stale:?}");
    assert!(tracker.candidates(id).unwrap().is_empty());
    tracker
        .hand_off(id, second.attempt, &hand_off_of("c"), at(62))
        .unwrap();
    assert_eq!(tracker.candidates(id).unwrap()[0].attempt, 2);
}

#[test]
fn take_gives_the_oldest_hand_off_first_and_numbers_its_steps_after_the_lanes() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (first, _) = handed(&mut tracker, "a", 0);
    let (second, _) = handed(&mut tracker, "b", 1);
    for seq in 0..3 {
        store
            .sql().unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, ?2, 'x', '{}', 0)",
                rusqlite::params![first.0, seq],
            )
            .unwrap();
    }
    let mut tracker = Tracker::new(&mut store);
    let taken = tracker
        .take(at(2), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(taken.unit.id, first);
    assert_eq!(taken.unit.state, State::Landing);
    assert_eq!(taken.candidate.steps_from, Some(3));
    let taken = tracker
        .take(at(3), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(
        (taken.unit.id, taken.candidate.steps_from),
        (second, Some(0))
    );
    assert!(
        tracker
            .take(at(4), None, &LanderTakes::Every)
            .unwrap()
            .is_none()
    );
    let landing: Vec<UnitId> = tracker
        .landing(&LanderTakes::Every)
        .unwrap()
        .iter()
        .map(|taken| taken.unit.id)
        .collect();
    assert_eq!(landing, [first, second]);
}

#[test]
fn land_marks_the_unit_done_and_the_candidate_landed() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (id, candidate) = handed(&mut tracker, "a", 0);
    tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    let done = tracker.land(id, candidate, "rebased", at(2)).unwrap();
    assert_eq!((done.state, done.candidate), (State::Done, None));
    let recorded = &tracker.candidates(id).unwrap()[0];
    assert_eq!(recorded.landed.as_deref(), Some("rebased"));
    assert_eq!(
        events(&tracker, id),
        [Event::Claim, Event::HandOff, Event::Take, Event::Land]
    );
    let again = tracker.land(id, candidate, "rebased", at(3));
    assert!(
        matches!(
            again,
            Err(Error::NotLanding {
                state: State::Done,
                ..
            })
        ),
        "{again:?}"
    );
}

#[test]
fn only_a_unit_being_landed_with_that_candidate_passes_the_candidate_fence() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (id, candidate) = handed(&mut tracker, "a", 0);
    let waiting = tracker.land(id, candidate, "c", at(1));
    assert!(
        matches!(
            waiting,
            Err(Error::NotLanding {
                state: State::ReadyToLand,
                ..
            })
        ),
        "{waiting:?}"
    );
    tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    let other = tracker.land(id, CandidateId(candidate.0 + 1), "c", at(2));
    assert!(matches!(other, Err(Error::NotLanding { .. })), "{other:?}");
    assert_eq!(unit(&tracker, id).state, State::Landing);
}

#[test]
fn refusals_are_counted_apart_from_attempts_and_escalate_at_their_own_limit() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store)
        .with_max_attempts(10)
        .with_max_refusals(2);
    let (id, candidate) = handed(&mut tracker, "a", 0);
    tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    let refusal = json!({ "refusal": "conflict", "onto": "abc" });
    let queued = tracker
        .refuse(id, candidate, &refusal, "the work conflicts", at(2))
        .unwrap();
    assert_eq!(
        (
            queued.state,
            queued.refusals,
            queued.attempt,
            queued.candidate
        ),
        (State::Queued, 1, 1, None)
    );
    assert_eq!(tracker.candidates(id).unwrap()[0].refusal, Some(refusal));
    let second = claim(&mut tracker, 3);
    assert_eq!(second.attempt, 2);
    let (_, candidate) = tracker.hand_off(id, 2, &hand_off_of("a-2"), at(3)).unwrap();
    tracker
        .take(at(4), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    let stuck = tracker
        .refuse(
            id,
            candidate,
            &json!({ "refusal": "failed" }),
            "suite failed",
            at(5),
        )
        .unwrap();
    assert_eq!(
        (stuck.state, stuck.refusals, stuck.attempt),
        (State::Stuck, 2, 2)
    );
    assert_eq!(*events(&tracker, id).last().unwrap(), Event::Escalate);
}

#[test]
fn put_backs_retry_without_counting_a_refusal_then_escalate_with_the_reason() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store).with_max_put_backs(3);
    let (id, candidate) = handed(&mut tracker, "a", 0);
    let why = json!({ "refusal": "no_verdict", "check": "suite", "why": "out of memory" });
    for round in 1..=2 {
        tracker
            .take(at(round), None, &LanderTakes::Every)
            .unwrap()
            .unwrap();
        let back = tracker
            .put_back(id, candidate, &why, "no verdict", at(round))
            .unwrap();
        assert_eq!(
            (back.state, back.refusals, back.candidate),
            (State::ReadyToLand, 0, Some(candidate))
        );
        let recorded = &tracker.candidates(id).unwrap()[0];
        assert_eq!(
            (recorded.put_backs, &recorded.refusal),
            (round as u32, &None)
        );
    }
    tracker
        .take(at(3), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    let stuck = tracker
        .put_back(id, candidate, &why, "no verdict", at(3))
        .unwrap();
    assert_eq!((stuck.state, stuck.refusals), (State::Stuck, 0));
    assert_eq!(tracker.candidates(id).unwrap()[0].refusal, Some(why));
    assert_eq!(
        events(&tracker, id),
        [
            Event::Claim,
            Event::HandOff,
            Event::Take,
            Event::PutBack,
            Event::Take,
            Event::PutBack,
            Event::Take,
            Event::Escalate
        ]
    );
}

#[test]
fn claim_waits_once_ten_units_wait_to_land_and_resumes_when_one_lands() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let mut handed_off = Vec::new();
    for n in 0..10 {
        handed_off.push(handed(&mut tracker, &format!("t{n}"), n));
    }
    tracker.add("next", "", "unit", at(20)).unwrap();
    assert_eq!(
        tracker.claim("lane", TTL, at(21)).unwrap(),
        Err(Wait::QueueFull {
            cap: QueueCap::Factorys(10),
            held_by: QueueHeld {
                open_pull_requests: 0,
                lander_candidates: 10
            }
        })
    );
    let (id, candidate) = handed_off[0];
    tracker
        .take(at(22), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(
        tracker.claim("lane", TTL, at(22)).unwrap(),
        Err(Wait::QueueFull {
            cap: QueueCap::Factorys(10),
            held_by: QueueHeld {
                open_pull_requests: 0,
                lander_candidates: 10
            }
        })
    );
    tracker.land(id, candidate, "c", at(23)).unwrap();
    assert!(tracker.claim("lane", TTL, at(24)).unwrap().is_ok());
}

#[test]
fn the_queue_cap_is_configurable_and_an_empty_queue_still_says_empty() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store).with_queue_cap(1);
    handed(&mut tracker, "a", 0);
    assert_eq!(tracker.claim("lane", TTL, at(1)).unwrap(), Err(Wait::Empty));
    tracker.add("b", "", "unit", at(2)).unwrap();
    assert_eq!(
        tracker.claim("lane", TTL, at(3)).unwrap(),
        Err(Wait::QueueFull {
            cap: QueueCap::Factorys(1),
            held_by: QueueHeld {
                open_pull_requests: 0,
                lander_candidates: 1
            }
        })
    );
}

#[test]
fn units_of_every_scope_are_counted_against_the_cap_of_the_run_as_against_the_factorys() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    for (second, scope) in [Some("zelda"), Some("link"), None].into_iter().enumerate() {
        handed_in(&mut tracker, scope, i64::try_from(second).unwrap());
    }
    tracker.add("next", "", "unit", at(4)).unwrap();
    let up = Up {
        lanes: Some(1),
        queue_cap: NewQueueCap::Runs(3.try_into().unwrap()),
        ..Up::default()
    };
    let run = Runs::new(&mut store).up(&up, at(5)).unwrap().run;
    let of_the_run = QueueCap::of(Some(&run), 9);
    let of_the_factory = QueueCap::of(None, 3);
    for cap in [of_the_run, of_the_factory] {
        let wait = Tracker::new(&mut store)
            .with_queue_cap(cap)
            .claim("lane-1", TTL, at(6))
            .unwrap()
            .unwrap_err();
        assert!(
            matches!(wait, Wait::QueueFull { cap: named, .. } if named == cap),
            "{wait:?}"
        );
    }
}

#[test]
fn parking_or_dropping_a_waiting_candidate_lets_go_of_it_and_keeps_its_row() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (parked, _) = handed(&mut tracker, "a", 0);
    let (dropped, _) = handed(&mut tracker, "b", 1);
    let unit = tracker.park(parked, "later", at(2)).unwrap();
    assert_eq!((unit.state, unit.candidate), (State::Parked, None));
    let unit = tracker.drop_unit(dropped, "no", at(2)).unwrap();
    assert_eq!((unit.state, unit.candidate), (State::Dropped, None));
    assert_eq!(tracker.candidates(parked).unwrap().len(), 1);
    assert_eq!(tracker.candidates(dropped).unwrap().len(), 1);
    assert!(
        tracker
            .take(at(3), None, &LanderTakes::Every)
            .unwrap()
            .is_none()
    );
    let unparked = tracker.unpark(parked, "", at(4)).unwrap();
    assert_eq!(unparked.state, State::Queued);
}

#[test]
fn the_previous_candidate_is_the_newest_one_from_a_lower_attempt() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store).with_max_refusals(5);
    let (id, candidate) = handed(&mut tracker, "a", 0);
    tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    tracker
        .refuse(id, candidate, &json!({ "refusal": "conflict" }), "", at(2))
        .unwrap();
    let second = claim(&mut tracker, 3);
    let previous = tracker::previous_candidate(store.sql().unwrap(), id, second.attempt)
        .unwrap()
        .unwrap();
    assert_eq!((previous.attempt, previous.commit.as_str()), (1, "a-1"));
    assert!(
        tracker::previous_candidate(store.sql().unwrap(), id, 1)
            .unwrap()
            .is_none()
    );
}

#[test]
fn what_a_unit_was_stuck_for_is_found_since_its_attempt_through_later_stops() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("a", "", "unit", at(0)).unwrap();
    for (second, cause) in [(1, Cause::brings_back()), (3, Cause::NeedsOperator)] {
        let claim = claim(&mut tracker, second);
        tracker
            .escalate_with_cause(id, claim.attempt, "", cause, at(second))
            .unwrap();
        tracker.requeue(id, "", at(second + 1)).unwrap();
    }
    let stuck_since = |attempt, cause: &Cause| {
        tracker::was_stuck_for_since(store.sql().unwrap(), id, attempt, cause).unwrap()
    };
    assert!(stuck_since(1, &Cause::brings_back()));
    assert!(!stuck_since(2, &Cause::brings_back()));
    assert!(stuck_since(2, &Cause::NeedsOperator));
    assert!(!stuck_since(1, &Cause::StopTime));
}

#[test]
fn only_a_unit_being_landed_can_be_recalled_and_it_keeps_its_candidate() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (id, candidate) = handed(&mut tracker, "a", 0);
    let waiting = tracker.recall(id, "", at(1));
    assert!(matches!(waiting, Err(Error::Illegal(_))), "{waiting:?}");
    tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    let recalling = tracker.recall(id, "wrong approach", at(2)).unwrap();
    assert_eq!(
        (recalling.state, recalling.candidate),
        (State::Recalling, Some(candidate))
    );
    assert_eq!(tracker.landing(&LanderTakes::Every).unwrap()[0].unit.id, id);
    let parked = tracker.stop(id, candidate, "recalled", at(3)).unwrap();
    assert_eq!(
        (parked.state, parked.candidate, parked.refusals),
        (State::Parked, None, 0)
    );
    assert_eq!(tracker.candidates(id).unwrap()[0].landed, None);
}

#[test]
fn a_recalled_unit_whose_push_already_landed_is_done() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (id, candidate) = handed(&mut tracker, "a", 0);
    tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    tracker.recall(id, "", at(2)).unwrap();
    let done = tracker.land(id, candidate, "pushed", at(3)).unwrap();
    assert_eq!(done.state, State::Done);
    assert_eq!(
        events(&tracker, id)[2..],
        [Event::Take, Event::Recall, Event::Land]
    );
}

#[test]
fn a_put_back_on_a_broken_base_counts_nothing_and_waits_until_the_tip_moves() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store).with_max_put_backs(1);
    let (id, candidate) = handed(&mut tracker, "a", 0);
    for round in 1..=3 {
        tracker
            .take(at(round), Some("t0"), &LanderTakes::Every)
            .unwrap()
            .unwrap();
        let back = tracker
            .put_back_on_broken_base(id, candidate, "t1", "the branch is broken", at(round))
            .unwrap();
        assert_eq!(
            (back.state, back.refusals, back.candidate),
            (State::ReadyToLand, 0, Some(candidate))
        );
        let recorded = &tracker.candidates(id).unwrap()[0];
        assert_eq!(
            (
                recorded.put_backs,
                &recorded.refusal,
                recorded.broken_base.as_deref()
            ),
            (0, &None, Some("t1"))
        );
    }
    assert_eq!(
        tracker.broken_bases_waiting(&LanderTakes::Every).unwrap(),
        ["t1"]
    );
    assert!(
        tracker
            .take(at(4), Some("t1"), &LanderTakes::Every)
            .unwrap()
            .is_none()
    );
    assert!(
        tracker
            .take(at(4), None, &LanderTakes::Every)
            .unwrap()
            .is_none(),
        "with the tip unknown a candidate tried on a broken base waits"
    );
    let (other, _) = handed(&mut tracker, "b", 5);
    let taken = tracker
        .take(at(6), Some("t1"), &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(
        taken.unit.id, other,
        "a candidate not tried on the tip is taken"
    );
    let again = tracker
        .take(at(7), Some("t2"), &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(again.unit.id, id, "once the tip moves it is tried again");
}

#[test]
fn candidates_waiting_on_a_broken_base_leave_room_to_claim_the_fix_and_are_not_on_their_way() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    for n in 0..10 {
        let (id, candidate) = handed(&mut tracker, &format!("t{n}"), n);
        tracker
            .take(at(n), None, &LanderTakes::Every)
            .unwrap()
            .unwrap();
        tracker
            .put_back_on_broken_base(id, candidate, "tip", "the branch is broken", at(n))
            .unwrap();
    }
    assert_eq!(tracker.on_its_way(at(20)).unwrap(), 0);
    tracker.add("the fix", "", "unit", at(20)).unwrap();
    assert_eq!(tracker.on_its_way(at(20)).unwrap(), 1);
    assert!(
        tracker.claim("lane", TTL, at(21)).unwrap().is_ok(),
        "ten candidates waiting on a broken branch must not keep the fix from being claimed"
    );
}

fn handed_in(tracker: &mut Tracker<'_>, scope: Option<&str>, second: i64) -> UnitId {
    let title = scope.unwrap_or("none");
    let id = tracker.add(title, "", "unit", at(second)).unwrap();
    let claim = claim(tracker, second);
    tracker
        .hand_off(
            id,
            claim.attempt,
            &HandOff {
                scope: scope.map(String::from),
                ..hand_off_of(&format!("{title}-{second}"))
            },
            at(second),
        )
        .unwrap();
    id
}

fn shared_lander() -> LanderTakes {
    LanderTakes::Shared {
        named: vec![String::from("zelda"), String::from("link")],
    }
}

fn taken_by(tracker: &mut Tracker<'_>, takes: &LanderTakes, second: i64) -> Vec<UnitId> {
    let mut taken = Vec::new();
    while let Some(next) = tracker.take(at(second), None, takes).unwrap() {
        taken.push(next.unit.id);
    }
    taken
}

fn landing_in(tracker: &Tracker<'_>, takes: &LanderTakes) -> Vec<UnitId> {
    tracker
        .landing(takes)
        .unwrap()
        .iter()
        .map(|taken| taken.unit.id)
        .collect()
}

#[test]
fn a_lander_takes_only_its_scopes_candidates_and_the_shared_one_takes_any_no_scope_names() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let zelda = handed_in(&mut tracker, Some("zelda"), 0);
    let shared = handed_in(&mut tracker, Some("shared"), 1);
    let unscoped = handed_in(&mut tracker, None, 2);
    let link = handed_in(&mut tracker, Some("link"), 3);
    let forgotten = handed_in(&mut tracker, Some("ganon"), 4);
    let zelda_lander = LanderTakes::Scope(String::from("zelda"));
    assert_eq!(taken_by(&mut tracker, &zelda_lander, 5), [zelda]);
    assert_eq!(
        taken_by(&mut tracker, &shared_lander(), 6),
        [shared, unscoped, forgotten]
    );
    assert_eq!(landing_in(&tracker, &zelda_lander), [zelda]);
    assert_eq!(
        landing_in(&tracker, &shared_lander()),
        [shared, unscoped, forgotten]
    );
    assert_eq!(
        landing_in(&tracker, &LanderTakes::Every),
        [zelda, shared, unscoped, forgotten]
    );
    assert_eq!(
        tracker::scopes_to_land(store.sql().unwrap()).unwrap(),
        [
            None,
            Some(String::from("ganon")),
            Some(String::from("link")),
            Some(String::from("shared")),
            Some(String::from("zelda")),
        ]
    );
    let mut tracker = Tracker::new(&mut store);
    assert_eq!(taken_by(&mut tracker, &LanderTakes::Every, 7), [link]);
}

#[test]
fn the_lander_of_a_factory_with_no_scopes_takes_every_candidate_in_order() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let zelda = handed_in(&mut tracker, Some("zelda"), 0);
    let unscoped = handed_in(&mut tracker, None, 1);
    let shared = handed_in(&mut tracker, Some("shared"), 2);
    assert_eq!(
        taken_by(&mut tracker, &LanderTakes::Every, 3),
        [zelda, unscoped, shared]
    );
}

#[test]
fn a_lander_waits_only_on_the_broken_bases_of_its_own_scopes_candidates() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let zelda = handed_in(&mut tracker, Some("zelda"), 0);
    let taken = tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    tracker
        .put_back_on_broken_base(zelda, taken.candidate.id, "t1", "broken", at(1))
        .unwrap();
    let zelda_lander = LanderTakes::Scope(String::from("zelda"));
    assert_eq!(tracker.broken_bases_waiting(&zelda_lander).unwrap(), ["t1"]);
    assert_eq!(
        tracker.broken_bases_waiting(&LanderTakes::Every).unwrap(),
        ["t1"]
    );
    assert!(
        tracker
            .broken_bases_waiting(&shared_lander())
            .unwrap()
            .is_empty()
    );
    assert!(
        tracker
            .broken_bases_waiting(&LanderTakes::Scope(String::from("link")))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn only_scopes_with_candidates_ready_or_landing_have_something_to_land() {
    let db = Db::new();
    let mut store = db.store();
    assert!(
        tracker::scopes_to_land(store.sql().unwrap())
            .unwrap()
            .is_empty()
    );
    let mut tracker = Tracker::new(&mut store);
    let zelda = handed_in(&mut tracker, Some("zelda"), 0);
    tracker.add("queued", "", "unit", at(1)).unwrap();
    let taken = tracker
        .take(at(2), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    assert_eq!(
        tracker::scopes_to_land(store.sql().unwrap()).unwrap(),
        [Some(String::from("zelda"))]
    );
    let mut tracker = Tracker::new(&mut store);
    tracker
        .land(zelda, taken.candidate.id, "landed", at(3))
        .unwrap();
    assert!(
        tracker::scopes_to_land(store.sql().unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_held_candidate_tried_on_a_broken_base_counts_as_passed_over_once_the_tip_moves() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let (id, _) = handed(&mut tracker, "Sweep the attic", 0);
    let taken = tracker
        .take(at(1), None, &LanderTakes::Every)
        .unwrap()
        .unwrap();
    tracker
        .put_back_on_broken_base(id, taken.candidate.id, "t1", "broken", at(1))
        .unwrap();
    let why = String::from("20% is left, under the 50%");
    let mut levels = tracker::HeldByLevel::default();
    levels.units.insert(id, Some(why.clone()));
    let mut tracker = tracker.with_held_by_level(&levels);
    let mut wait = |tip| {
        tracker
            .take_or_wait(at(2), Some(tip), &LanderTakes::Every)
            .unwrap()
            .unwrap_err()
    };
    assert_eq!(wait("t1"), tracker::Wait::Empty);
    assert_eq!(
        wait("t2"),
        tracker::Wait::UnderTheirLevel { queued: 1, why }
    );
}
