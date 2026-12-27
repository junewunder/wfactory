#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use jiff::{SignedDuration, Timestamp};
use machines::unit::State as UnitState;
use machines::wish::State;
use store::Store;
use tracker::{Claim, FiledAs, On, Outside, Probe, Probes, Resume, Tracker, UnitId, Wait};

const KEY: &str = "github:o/r#7";
const SESSION: &str = "a-session";
const LANE: &str = "lane-1";
const ASKED: &str = "digest";
const TTL: SignedDuration = SignedDuration::from_mins(5);

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap() + SignedDuration::from_mins(minute)
}

fn opened() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), uuid::Uuid::nil()).unwrap();
    (dir, store)
}

fn filed() -> FiledAs {
    FiledAs {
        key: KEY.to_owned(),
        shown: String::from("Fold the map (#7)"),
    }
}

fn claims(tracker: &mut Tracker<'_>, holder: &str, minute: i64) -> Result<Claim, Wait> {
    let listed = [Outside::new(KEY, "Fold the map", "issue")];
    tracker
        .claim_outside(holder, TTL, at(minute), &listed)
        .unwrap()
}

fn held_by_its_session(tracker: &mut Tracker<'_>) -> Claim {
    tracker.begin_to_file_a_wish(SESSION, ASKED, at(0)).unwrap();
    tracker
        .wish_is_filed(SESSION, ASKED, &filed(), at(0))
        .unwrap();
    claims(tracker, SESSION, 1).unwrap()
}

fn state(tracker: &Tracker<'_>) -> State {
    tracker.wish_of(SESSION, ASKED).unwrap().unwrap().state
}

fn is_offered_to_no_lane(tracker: &mut Tracker<'_>, unit: UnitId, minute: i64) {
    let now = at(minute);
    let claimed = tracker.claim(LANE, TTL, now).unwrap();
    assert_eq!(claimed, Err(Wait::Empty));
    assert_eq!(tracker.resume(LANE, TTL, now).unwrap(), Resume::NoneReady);
    assert!(tracker.queued_unfenced("github:", now).unwrap().is_empty());
    assert_eq!(tracker.claimable(now).unwrap(), BTreeSet::new());
    assert_eq!(tracker.on_its_way(now).unwrap(), 0);
    assert!(!tracker.any_waiting().unwrap());
    let kept_for = tracker.kept_for_the_session_that_asked(unit).unwrap();
    assert_eq!(kept_for.as_deref(), Some(SESSION));
}

fn waits_for_its_merge(store: &mut Store) -> UnitId {
    let claim = held_by_its_session(&mut Tracker::new(store));
    let unit = claim.unit.id;
    let input = serde_json::to_string(&tracker::WaitInput {
        on: vec![On::Probe {
            name: String::from("merged"),
            arg: String::from("7"),
        }],
        wake_on_stalled: false,
        give_up_after: None,
    })
    .unwrap();
    let change = store.change().unwrap();
    let began = at(1).as_millisecond();
    for (seq, kind, input) in [
        (0, tracker::PULL_REQUEST_STEP, "{}"),
        (1, tracker::WAIT_STEP, input.as_str()),
    ] {
        change
            .sql()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                (unit.0, claim.attempt, seq, kind, input, began),
            )
            .unwrap();
    }
    change
        .sql()
        .execute(
            "UPDATE effect SET result = '{}', ended_at = started_at WHERE unit = ?1 AND kind = ?2",
            (unit.0, tracker::PULL_REQUEST_STEP),
        )
        .unwrap();
    change.commit().unwrap();
    Tracker::new(store)
        .suspend(unit, claim.attempt, "waits", at(2))
        .unwrap();
    unit
}

fn is_merged(store: &mut Store) {
    let probe = Probe::new("merged", TTL, |_| Ok(Some(String::from("merged"))));
    Probes::new(store).run_due(&[probe], &|| at(3)).unwrap();
}

fn waits_only_on_the_owner(store: &Store) -> bool {
    let news = tracker::news(store.sql().unwrap(), tracker::Cursor::START, at(4), "none").unwrap();
    let mut items = news.items.iter();
    items.any(|item| item.kind == tracker::NewsKind::AllWaitOnTheOperator)
}

#[test]
fn a_wishs_unit_moves_by_itself_while_its_wait_goes_on_and_not_once_it_is_over() {
    let (_dir, mut store) = opened();
    let unit = waits_for_its_merge(&mut store);
    let mut tracker = Tracker::new(&mut store);
    let question = tracker::NewQuestion {
        title: "Which map?",
        name: Some("map"),
        ..tracker::NewQuestion::default()
    };
    tracker.add_question(&question, at(2)).unwrap();
    let asked = On::Question(tracker::QuestionRef::Name(String::from("map")));
    let blocked = tracker::NewUnit {
        title: "blocked",
        kind: "unit",
        needs: &[asked],
        ..tracker::NewUnit::default()
    };
    tracker.add_unit(&blocked, at(2)).unwrap();
    assert_eq!(tracker.moving(at(2)).unwrap(), BTreeSet::from([unit]));
    let full = |store: &mut Store| {
        let tracker = Tracker::new(store).with_queue_cap(1);
        tracker.landing_queue_full(at(4)).unwrap().unwrap()
    };
    let while_it_waits = full(&mut store);
    assert!(
        matches!(while_it_waits, Wait::QueueFull { .. }),
        "{while_it_waits:?}"
    );
    assert!(!waits_only_on_the_owner(&store));

    is_merged(&mut store);
    let wait = Tracker::new(&mut store).claim(LANE, TTL, at(4)).unwrap();
    assert!(
        matches!(&wait, Err(Wait::Blocked { in_flight: 0, open_questions }) if open_questions.len() == 1),
        "{wait:?}"
    );
    assert!(waits_only_on_the_owner(&store));
    let Wait::QueueFullOnTheOwner { on_the_owner, .. } = full(&mut store) else {
        panic!("nothing but the session empties the queue");
    };
    assert_eq!(on_the_owner.len(), 1, "{on_the_owner:?}");
    assert!(on_the_owner[0].contains(SESSION), "{on_the_owner:?}");
}

#[test]
fn a_wishs_unit_its_session_gave_back_or_lost_is_taken_by_that_session_and_no_lane() {
    for expires in [false, true] {
        let (_dir, mut store) = opened();
        let mut tracker = Tracker::new(&mut store);
        let claim = held_by_its_session(&mut tracker);
        let unit = claim.unit.id;
        if expires {
            tracker.expire(at(60), &|_| true).unwrap();
        } else {
            tracker
                .let_go(unit, claim.attempt, "handed back", at(60))
                .unwrap();
        }
        assert_eq!(tracker.show(unit).unwrap().0.state, UnitState::Queued);
        is_offered_to_no_lane(&mut tracker, unit, 61);
        let again = claims(&mut tracker, SESSION, 62).unwrap();
        assert_eq!(again.unit.id, unit);
        assert_eq!(state(&tracker), State::KeptForItsSession);
    }
}

#[test]
fn a_wishs_unit_whose_wait_is_over_is_resumed_by_a_take_of_it_and_by_no_lane() {
    let (_dir, mut store) = opened();
    let unit = waits_for_its_merge(&mut store);
    is_merged(&mut store);
    let mut tracker = Tracker::new(&mut store);
    let waits = tracker.waits(at(4)).unwrap();
    assert!(waits.iter().any(|wait| wait.unit == unit && wait.over));
    assert_eq!(tracker.on_its_way(at(4)).unwrap(), 0);
    let resumed = tracker.resume(LANE, TTL, at(4)).unwrap();
    assert_eq!(resumed, Resume::NoneReady);
    assert!(!tracker.any_waiting().unwrap());
    let taken = tracker.take_unit(unit, SESSION, TTL, at(5)).unwrap();
    assert_eq!(taken.unwrap().unit.id, unit);
}

#[test]
fn a_lane_whose_listing_offers_the_item_opens_it_to_every_lane() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    let claim = held_by_its_session(&mut tracker);
    let unit = claim.unit.id;
    tracker.let_go(unit, claim.attempt, "", at(2)).unwrap();
    let listed = claims(&mut tracker, LANE, 3).unwrap();
    assert_eq!(state(&tracker), State::OpenToLanes);
    tracker.let_go(unit, listed.attempt, "", at(4)).unwrap();
    let claimed = tracker.claim(LANE, TTL, at(5)).unwrap().unwrap();
    assert_eq!(claimed.unit.id, unit);
}

#[test]
fn a_wish_is_one_sessions_and_a_filing_that_was_cut_short_is_remembered() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    for minute in [0, 1] {
        tracker
            .begin_to_file_a_wish(SESSION, ASKED, at(minute))
            .unwrap();
        assert_eq!(state(&tracker), State::Filing);
    }
    tracker
        .begin_to_file_a_wish("another", ASKED, at(2))
        .unwrap();
    tracker
        .wish_is_filed(SESSION, ASKED, &filed(), at(3))
        .unwrap();
    assert_eq!(
        tracker.wish_of(SESSION, ASKED).unwrap().unwrap().filed,
        Some(filed())
    );
    assert!(tracker.is_a_wish_of(SESSION, KEY).unwrap());
    assert!(!tracker.is_a_wish_of("another", KEY).unwrap());
    let refused = tracker.begin_to_file_a_wish(SESSION, ASKED, at(4));
    assert!(refused.is_err(), "a filed wish is not filed again");
}
