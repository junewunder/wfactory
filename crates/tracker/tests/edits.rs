#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use machines::unit::{Event, State};
use store::Store;
use tracker::{
    Acting, EarlierText, Edited, Error, NewText, Tracker, Unit, UnitId, before_attempt, stuck_units,
};

const TTL: SignedDuration = SignedDuration::from_mins(5);

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap() + SignedDuration::from_mins(minute)
}

fn opened() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), uuid::Uuid::nil()).unwrap();
    (dir, store)
}

fn body(text: &str) -> NewText<'_> {
    NewText {
        title: None,
        body: Some(text),
    }
}

fn changed(edited: Edited) -> (Unit, EarlierText) {
    match edited {
        Edited::Changed { unit, was } => (*unit, was),
        Edited::AlreadySo(unit) => panic!("nothing changed: {unit:?}"),
    }
}

#[test]
fn each_edit_keeps_the_text_it_replaced_with_who_did_it_and_why() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store).acting(&Acting::new("overseer-1", "why").unwrap());
    let id = tracker.add("Fold", "Fold it once.", "unit", at(0)).unwrap();
    let (unit, was) = changed(
        tracker
            .edit(id, &body("Fold it twice."), "miscounted", at(1))
            .unwrap(),
    );
    assert_eq!(
        (unit.title.as_str(), unit.body.as_str()),
        ("Fold", "Fold it twice.")
    );
    assert_eq!(
        (was.title, was.body.as_deref()),
        (None, Some("Fold it once."))
    );
    let both = NewText {
        title: Some("Fold the map"),
        body: Some(""),
    };
    changed(tracker.edit(id, &both, "", at(2)).unwrap());

    let (unit, history) = tracker.show(id).unwrap();
    assert_eq!(
        (unit.title.as_str(), unit.body.as_str()),
        ("Fold the map", "")
    );
    let kept: Vec<_> = history
        .iter()
        .map(|edit| {
            let was = edit.was.clone().unwrap();
            assert_eq!(
                (edit.event, edit.from, edit.to, edit.actor.as_str()),
                (Event::Edit, State::Queued, State::Queued, "overseer-1")
            );
            (edit.note.as_str(), was.title, was.body.unwrap())
        })
        .collect();
    assert_eq!(
        kept,
        [
            ("miscounted", None, String::from("Fold it once.")),
            (
                "",
                Some(String::from("Fold")),
                String::from("Fold it twice.")
            ),
        ]
    );
}

#[test]
fn an_edit_to_the_same_text_or_to_no_title_records_nothing() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("Fold", "Fold it once.", "unit", at(0)).unwrap();
    let same = NewText {
        title: Some("Fold"),
        body: Some("Fold it once."),
    };
    let edited = tracker.edit(id, &same, "", at(1)).unwrap();
    assert!(matches!(edited, Edited::AlreadySo(_)), "{edited:?}");
    let untitled = NewText {
        title: Some(""),
        body: Some("Fold it twice."),
    };
    let refused = tracker.edit(id, &untitled, "", at(1)).unwrap_err();
    assert!(matches!(refused, Error::EmptyTitle), "{refused}");
    let (unit, history) = tracker.show(id).unwrap();
    assert_eq!(unit.body, "Fold it once.");
    assert!(history.is_empty(), "{history:?}");
}

fn refused(tracker: &mut Tracker<'_>, id: UnitId, says: &str) {
    let before = tracker.show(id).unwrap();
    let refused = tracker.edit(id, &body("Other."), "", at(9)).unwrap_err();
    assert!(refused.to_string().contains(says), "{says} in {refused}");
    assert_eq!(tracker.show(id).unwrap(), before);
}

#[test]
fn a_unit_an_attempt_works_on_or_that_ended_keeps_its_text_and_the_refusal_says_what_to_do() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("Fold", "Fold it once.", "unit", at(0)).unwrap();
    tracker.claim("lane-1", TTL, at(1)).unwrap().unwrap();
    refused(&mut tracker, id, "`tracker tell 1 TEXT`");
    refused(&mut tracker, id, "`tracker park 1`");
    tracker.park(id, "", at(2)).unwrap();
    refused(&mut tracker, id, "once it is parked");
    tracker.finish(id, 1, "", at(3)).unwrap();
    refused(&mut tracker, id, "`tracker add --like 1`");
}

#[test]
fn a_stuck_units_edit_counts_as_tried_and_its_reason_reaches_the_next_attempt() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store).acting(&Acting::new("overseer-1", "why").unwrap());
    let id = tracker.add("Fold", "Fold it once.", "unit", at(0)).unwrap();
    tracker.claim("lane-1", TTL, at(1)).unwrap().unwrap();
    tracker.escalate(id, 1, "which way?", at(2)).unwrap();
    changed(
        tracker
            .edit(id, &body("Fold it east."), "east was meant", at(3))
            .unwrap(),
    );
    tracker.requeue(id, "", at(4)).unwrap();
    let claim = tracker.claim("lane-1", TTL, at(5)).unwrap().unwrap();
    assert_eq!(
        (claim.attempt, claim.unit.body.as_str()),
        (2, "Fold it east.")
    );
    tracker.escalate(id, 2, "which way?", at(6)).unwrap();

    let conn = store.sql().unwrap();
    let said = before_attempt(conn, id, 2).unwrap().owner_said;
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].note, "east was meant");
    let tried: Vec<Event> = stuck_units(conn).unwrap()[0]
        .tried
        .iter()
        .map(|tried| tried.event)
        .collect();
    assert_eq!(tried, [Event::Edit, Event::Requeue]);
}
