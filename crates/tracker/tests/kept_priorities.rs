#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{
    Acting, ClosedIssue, Error, NewPriority, NewUnit, Outside, PlanEntry, Prioritized, Tracker,
    Unit, UnitId,
};

const KEY: &str = "github:o/r#7";
const OTHER: &str = "github:o/r#8";

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap() + SignedDuration::from_mins(minute)
}

fn opened() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), uuid::Uuid::nil()).unwrap();
    (dir, store)
}

fn keep(tracker: &mut Tracker<'_>, key: &str, new: NewPriority, minute: i64) -> i64 {
    match tracker.prioritize_issue(key, new, at(minute)).unwrap() {
        Prioritized::Issue(kept) => kept.priority,
        Prioritized::Unit(unit) => panic!("{key} has a unit: {unit:?}"),
    }
}

fn taken(tracker: &mut Tracker<'_>, key: &str, minute: i64) -> Unit {
    let ttl = SignedDuration::from_mins(5);
    let candidate = Outside::new(key, "Fold the map", "issue");
    tracker
        .claim_outside("lane", ttl, at(minute), &[candidate])
        .unwrap()
        .unwrap()
        .unit
}

fn kept(tracker: &Tracker<'_>) -> Vec<(String, i64)> {
    let kept = tracker.kept_priorities().unwrap();
    kept.into_iter()
        .map(|kept| (kept.key, kept.priority))
        .collect()
}

#[test]
fn a_priority_waits_under_the_issues_key_and_only_the_first_unit_gets_it() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    keep(&mut tracker, KEY, NewPriority::Exactly(5), 1);
    keep(&mut tracker, KEY, NewPriority::Exactly(7), 2);
    assert!(tracker.list(None).unwrap().is_empty(), "no unit is made");
    assert_eq!(kept(&tracker), [(KEY.to_owned(), 7)]);

    assert_eq!(taken(&mut tracker, OTHER, 3).priority, 0);
    let first = taken(&mut tracker, KEY, 3);
    assert_eq!(first.priority, 7);
    assert!(kept(&tracker).is_empty());

    tracker.release(first.id, first.attempt, "", at(4)).unwrap();
    tracker.drop_unit(first.id, "", at(5)).unwrap();
    assert_eq!(taken(&mut tracker, KEY, 6).priority, 0);
}

#[test]
fn every_way_to_add_a_unit_under_the_key_gives_it_the_kept_priority() {
    type Adds = fn(&mut Tracker<'_>, i64) -> UnitId;
    let ways: [Adds; 2] = [
        |tracker, priority| {
            let new = NewUnit {
                title: "Fold the map",
                kind: "issue",
                priority,
                ..NewUnit::default()
            };
            tracker.ensure_outside(KEY, &new, at(2)).unwrap().id()
        },
        |tracker, priority| {
            let entry = serde_json::json!({"title": "Fold it", "key": KEY, "priority": priority});
            let plan: [PlanEntry; 1] = [serde_json::from_value(entry).unwrap()];
            let previewed = tracker.preview_plan(&plan, at(2)).unwrap();
            assert_eq!(previewed.len(), 1);
            assert_eq!(kept(tracker).len(), 1, "a preview uses nothing up");
            let added = tracker.add_plan(&plan, at(2)).unwrap().remove(0);
            let (unit, _) = tracker.show(added.id.unwrap()).unwrap();
            assert_eq!(added.priority, unit.priority);
            unit.id
        },
    ];
    for add in ways {
        for (own, gets) in [(0, 5), (3, 3)] {
            let (_dir, mut store) = opened();
            let mut tracker = Tracker::new(&mut store);
            keep(&mut tracker, KEY, NewPriority::Exactly(5), 1);
            let id = add(&mut tracker, own);
            assert_eq!(tracker.show(id).unwrap().0.priority, gets);
            assert!(kept(&tracker).is_empty());
        }
    }
}

#[test]
fn first_goes_above_every_queued_unit_and_every_kept_priority() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    let low = tracker.add("low", "", "issue", at(0)).unwrap();
    tracker.prioritize(low, -4, at(0)).unwrap();
    assert_eq!(
        keep(&mut tracker, KEY, NewPriority::First, 1),
        1,
        "an issue with no unit counts as 0"
    );
    tracker.prioritize(low, 10, at(1)).unwrap();
    assert_eq!(keep(&mut tracker, KEY, NewPriority::First, 2), 11);
    assert_eq!(keep(&mut tracker, OTHER, NewPriority::First, 3), 12);
    assert_eq!(
        keep(&mut tracker, OTHER, NewPriority::First, 4),
        12,
        "what is first already stays as it is"
    );
    let unit = tracker
        .prioritize_unit(low, NewPriority::First, at(4))
        .unwrap();
    assert_eq!(unit.priority, 13);
    keep(&mut tracker, OTHER, NewPriority::Exactly(i64::MAX), 5);
    let refused = tracker.prioritize_issue(KEY, NewPriority::First, at(6));
    assert!(
        matches!(refused, Err(Error::NoPriorityIsHigher)),
        "{refused:?}"
    );
}

#[test]
fn an_issue_whose_unit_was_added_meanwhile_has_the_unit_prioritized() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    let id = taken(&mut tracker, KEY, 1).id;
    let set = tracker.prioritize_issue(KEY, NewPriority::Exactly(4), at(2));
    assert!(
        matches!(&set, Ok(Prioritized::Unit(unit)) if unit.id == id && unit.priority == 4),
        "{set:?}"
    );
    assert!(kept(&tracker).is_empty());
}

fn closed_at(tracker: &mut Tracker<'_>, minute: i64) -> Vec<String> {
    let closed = ClosedIssue {
        key: KEY.to_owned(),
        at: at(minute),
    };
    tracker.end_kept_priorities(&[closed], at(minute)).unwrap()
}

fn priority_of(tracker: &Tracker<'_>, id: UnitId) -> i64 {
    tracker.show(id).unwrap().0.priority
}

#[test]
fn a_close_after_the_priority_was_set_also_ends_it_on_the_unit_that_got_it() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    keep(&mut tracker, KEY, NewPriority::Exactly(5), 2);
    let unit = taken(&mut tracker, KEY, 4);
    tracker.release(unit.id, unit.attempt, "", at(5)).unwrap();
    assert!(closed_at(&mut tracker, 1).is_empty());
    assert_eq!(priority_of(&tracker, unit.id), 5);
    assert_eq!(
        closed_at(&mut tracker, 3),
        [KEY],
        "closed before the unit got it, seen only afterwards"
    );
    assert_eq!(priority_of(&tracker, unit.id), 0);
    assert!(closed_at(&mut tracker, 3).is_empty());
}

#[test]
fn a_priority_set_on_the_unit_itself_ends_only_with_a_later_close() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    keep(&mut tracker, KEY, NewPriority::Exactly(5), 1);
    let unit = taken(&mut tracker, KEY, 2);
    tracker.release(unit.id, unit.attempt, "", at(2)).unwrap();
    tracker.prioritize(unit.id, 5, at(4)).unwrap();
    assert!(closed_at(&mut tracker, 3).is_empty());
    assert_eq!(priority_of(&tracker, unit.id), 5, "set after the close");
    assert_eq!(closed_at(&mut tracker, 6), [KEY]);
    assert_eq!(priority_of(&tracker, unit.id), 0);
    tracker.prioritize(unit.id, 8, at(7)).unwrap();
    assert!(closed_at(&mut tracker, 6).is_empty());
    assert_eq!(priority_of(&tracker, unit.id), 8);
}

#[test]
fn a_dropped_units_priority_neither_comes_back_nor_stops_a_new_one() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    keep(&mut tracker, KEY, NewPriority::Exactly(5), 1);
    let unit = taken(&mut tracker, KEY, 2);
    tracker.release(unit.id, unit.attempt, "", at(3)).unwrap();
    tracker.drop_unit(unit.id, "", at(3)).unwrap();
    assert_eq!(keep(&mut tracker, KEY, NewPriority::First, 4), 1);
    tracker.prioritize(unit.id, 9, at(5)).unwrap();
    assert_eq!(kept(&tracker), [(KEY.to_owned(), 1)]);
    assert_eq!(taken(&mut tracker, KEY, 6).priority, 1);
}

#[test]
fn a_kept_priority_ends_once_its_issue_is_closed_after_it_was_set() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    keep(&mut tracker, KEY, NewPriority::Exactly(5), 2);
    keep(&mut tracker, OTHER, NewPriority::Exactly(6), 2);
    assert!(
        closed_at(&mut tracker, 1).is_empty(),
        "a priority set on a closed issue waits for it to be opened"
    );
    assert_eq!(closed_at(&mut tracker, 3), [KEY]);
    assert_eq!(kept(&tracker), [(OTHER.to_owned(), 6)]);
    keep(&mut tracker, KEY, NewPriority::Exactly(8), 4);
    assert!(closed_at(&mut tracker, 3).is_empty());
    assert_eq!(taken(&mut tracker, KEY, 5).priority, 8);
}

#[test]
fn the_log_keeps_who_set_a_kept_priority_and_which_unit_got_it() {
    let (_dir, mut store) = opened();
    let overseer = Acting::new("overseer-1", "it blocks the most").unwrap();
    let mut tracker = Tracker::new(&mut store).acting(&overseer);
    keep(&mut tracker, KEY, NewPriority::Exactly(5), 1);
    let id = taken(&mut tracker, KEY, 2).id;
    let moves = store.transitions("kept_priority", 1).unwrap();
    let [set, given] = moves.as_slice() else {
        panic!("{moves:?}");
    };
    assert_eq!(
        (set.actor.as_str(), set.note.as_str()),
        ("overseer-1", "it blocks the most")
    );
    assert_eq!(given.event, "give_to_unit");
    assert_eq!(given.detail["unit"], id.0);
}
