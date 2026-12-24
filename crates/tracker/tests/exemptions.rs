#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{
    Acting, Cursor, Error, Exemption, NewUnit, NewsItem, NewsKind, OWNER_ACTOR, Tier, Tracker,
    UnitId, news,
};

const KEY: &str = "github:o/r#7";
const WAITS: &str = "Move the parts (unit 9), which is changing src/a.rs";

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap() + SignedDuration::from_mins(minute)
}

fn opened() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), uuid::Uuid::nil()).unwrap();
    (dir, store)
}

fn by(name: &str, why: &str) -> Acting {
    Acting::new(name, why).unwrap()
}

fn issue_unit(store: &mut Store, key: &str) -> UnitId {
    let new = NewUnit {
        title: "End the conflicts",
        kind: "issue",
        ..NewUnit::default()
    };
    Tracker::new(store)
        .ensure_outside(key, &new, at(0))
        .unwrap()
        .id()
}

#[test]
fn an_exemption_is_kept_for_an_issue_with_no_unit_and_follows_it_into_its_unit_until_that_is_done()
{
    let (_dir, mut store) = opened();
    let overseer = by("overseer-1", "it ends the conflicts");
    let made = Tracker::new(&mut store)
        .acting(&overseer)
        .exempt(KEY, at(1))
        .unwrap();
    let mut kept = Exemption {
        key: String::from(KEY),
        unit: None,
        title: None,
        by: String::from("overseer-1"),
        at: at(1),
        why: String::from("it ends the conflicts"),
    };
    assert_eq!(made, kept);
    assert_eq!(
        Tracker::new(&mut store).exemptions().unwrap(),
        [kept.clone()]
    );

    let unit = issue_unit(&mut store, KEY);
    kept.unit = Some(unit);
    kept.title = Some(String::from("End the conflicts"));
    let ttl = SignedDuration::from_mins(5);
    let mut tracker = Tracker::new(&mut store);
    let claim = tracker.claim("lane", ttl, at(2)).unwrap().unwrap();
    tracker
        .release(unit, claim.attempt, "try again", at(3))
        .unwrap();
    assert_eq!(
        tracker.exemptions().unwrap(),
        [kept],
        "a unit handed back to the queue is still exempt"
    );
    let claim = tracker.claim("lane", ttl, at(4)).unwrap().unwrap();
    tracker
        .finish(unit, claim.attempt, "landed", at(5))
        .unwrap();
    assert!(tracker.exemptions().unwrap().is_empty());
    let refused = tracker
        .unexempt(KEY, at(6))
        .and_then(|_| tracker.acting(&overseer).exempt(KEY, at(6)));
    assert!(
        matches!(refused, Err(Error::ExemptsNothing { .. })),
        "{refused:?}"
    );
}

#[test]
fn the_log_keeps_who_exempted_what_and_why_also_once_it_is_taken_back() {
    let (_dir, mut store) = opened();
    for (minute, who, why) in [
        (1, "overseer-1", "it ends the conflicts"),
        (3, OWNER_ACTOR, "again"),
    ] {
        Tracker::new(&mut store)
            .acting(&by(who, why))
            .exempt(KEY, at(minute))
            .unwrap();
        Tracker::new(&mut store)
            .acting(&by("overseer-2", "it can wait"))
            .unexempt(KEY, at(minute + 1))
            .unwrap();
        assert!(Tracker::new(&mut store).exemptions().unwrap().is_empty());
    }
    let kept: Vec<_> = store
        .transitions("hold_exemption", 1)
        .unwrap()
        .into_iter()
        .map(|moved| {
            assert_eq!(moved.detail["key"], KEY);
            (moved.event, moved.actor, moved.note)
        })
        .collect();
    let said = |event: &str, who: &str, why: &str| (event.into(), who.into(), why.into());
    assert_eq!(
        kept,
        [
            said("exempt", "overseer-1", "it ends the conflicts"),
            said("take_back", "overseer-2", "it can wait"),
            said("exempt", OWNER_ACTOR, "again"),
            said("take_back", "overseer-2", "it can wait"),
        ]
    );
}

#[test]
fn an_exemption_needs_a_reason_and_each_refusal_says_what_stands() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    let unexplained = tracker.exempt(KEY, at(1)).unwrap_err().to_string();
    assert!(unexplained.contains("--note WHY"), "{unexplained}");
    let mut tracker = tracker.acting(&by("overseer-1", "it ends the conflicts"));
    tracker.exempt(KEY, at(1)).unwrap();
    let twice = tracker.exempt(KEY, at(2)).unwrap_err().to_string();
    assert!(
        twice.contains("by overseer-1: it ends the conflicts"),
        "{twice}"
    );
    let other = tracker
        .unexempt("github:o/r#8", at(2))
        .unwrap_err()
        .to_string();
    assert!(other.contains(KEY), "{other}");
}

fn watch(store: &mut Store, held: &[UnitId], first: Option<UnitId>, minute: i64) {
    let held: BTreeMap<UnitId, String> = held
        .iter()
        .map(|unit| (*unit, String::from(WAITS)))
        .collect();
    Tracker::new(store)
        .watch_held(&held, first, at(minute))
        .unwrap();
}

fn told(store: &Store, after: Cursor, minute: i64) -> (Vec<NewsItem>, Cursor) {
    let told = news(store.sql().unwrap(), after, at(minute), "").unwrap();
    let held = told
        .items
        .into_iter()
        .filter(|item| item.kind == NewsKind::HeldLong)
        .collect();
    (held, told.cursor)
}

#[test]
fn a_unit_first_in_line_and_held_for_more_than_an_hour_is_told_once_with_its_files_and_the_command()
{
    let (_dir, mut store) = opened();
    let unit = issue_unit(&mut store, KEY);
    for minute in [0, 30, 60] {
        watch(&mut store, &[unit], Some(unit), minute);
        assert!(told(&store, Cursor::START, minute).0.is_empty());
    }
    watch(&mut store, &[unit], Some(unit), 65);
    let (items, cursor) = told(&store, Cursor::START, 65);
    let [item] = items.as_slice() else {
        panic!("{items:?}");
    };
    assert_eq!((item.unit, item.at), (Some(unit), at(65)));
    assert_eq!(item.title.as_deref(), Some("End the conflicts"));
    assert_eq!(item.kind.tier(), Tier::Wake);
    let command = format!("`tracker exempt {unit} --note WHY`");
    assert!(
        item.says.contains(WAITS) && item.says.contains(&command),
        "{}",
        item.says
    );
    watch(&mut store, &[unit], Some(unit), 200);
    assert!(told(&store, cursor, 200).0.is_empty(), "told only once");

    watch(&mut store, &[], None, 205);
    assert!(
        told(&store, Cursor::START, 205).0.is_empty(),
        "a hold that has lifted is no news"
    );
    watch(&mut store, &[unit], Some(unit), 210);
    watch(&mut store, &[unit], Some(unit), 270);
    assert!(told(&store, cursor, 270).0.is_empty(), "a new hour began");
    watch(&mut store, &[unit], Some(unit), 275);
    assert_eq!(told(&store, cursor, 275).0.len(), 1);
}

#[test]
fn a_held_unit_behind_another_is_told_only_once_it_is_first_with_its_whole_wait_counted() {
    let (_dir, mut store) = opened();
    let unit = issue_unit(&mut store, KEY);
    let ahead = issue_unit(&mut store, "github:o/r#8");
    watch(&mut store, &[unit], Some(ahead), 0);
    watch(&mut store, &[unit], Some(ahead), 90);
    assert!(told(&store, Cursor::START, 90).0.is_empty());
    watch(&mut store, &[unit], Some(unit), 95);
    let (items, _) = told(&store, Cursor::START, 95);
    assert_eq!(items.len(), 1);
    assert!(
        items[0].says.contains(&at(0).to_string()),
        "{}",
        items[0].says
    );
}
