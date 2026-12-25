#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{
    Acting, Error, NewUnit, Outside, PlanEntry, Tracker, UnderKey, UnitId, UnitOrParkedIssue, Wait,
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

fn park(tracker: &mut Tracker<'_>, until: Option<i64>, minute: i64) {
    let parked = tracker.park_issue(KEY, until.map(at), at(minute)).unwrap();
    assert!(matches!(parked, UnitOrParkedIssue::Issue(_)), "{parked:?}");
}

fn parked(tracker: &Tracker<'_>, minute: i64) -> Vec<String> {
    let parked = tracker.parked_issues(at(minute)).unwrap();
    parked.into_iter().map(|issue| issue.key).collect()
}

fn claimed(tracker: &mut Tracker<'_>, keys: &[&str], minute: i64) -> Result<String, Wait> {
    let candidates: Vec<Outside> = keys
        .iter()
        .map(|key| Outside::new(key, "Fold the map", "issue"))
        .collect();
    tracker
        .claim_outside(
            "lane",
            SignedDuration::from_mins(5),
            at(minute),
            &candidates,
        )
        .unwrap()
        .map(|claim| claim.unit.key.unwrap())
}

#[test]
fn a_claim_passes_over_a_parked_issue_for_a_later_one_until_it_is_unparked() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    park(&mut tracker, None, 1);
    assert!(tracker.list(None).unwrap().is_empty(), "no unit is made");
    assert_eq!(claimed(&mut tracker, &[KEY], 2), Err(Wait::Empty));
    assert_eq!(claimed(&mut tracker, &[KEY, OTHER], 2).unwrap(), OTHER);
    tracker.unpark_issue(KEY, at(3)).unwrap();
    assert!(parked(&tracker, 3).is_empty());
    assert_eq!(claimed(&mut tracker, &[KEY], 3).unwrap(), KEY);
}

#[test]
fn a_length_ends_by_itself_whether_or_not_anything_recorded_its_end() {
    for records_the_end in [true, false] {
        let (_dir, mut store) = opened();
        let mut tracker = Tracker::new(&mut store);
        park(&mut tracker, Some(60), 1);
        assert!(
            tracker
                .end_parks_whose_time_is_up(at(59))
                .unwrap()
                .is_empty()
        );
        assert_eq!(parked(&tracker, 59), [KEY]);
        assert_eq!(claimed(&mut tracker, &[KEY], 59), Err(Wait::Empty));
        assert!(parked(&tracker, 60).is_empty());
        let refused = tracker.unpark_issue(KEY, at(60));
        assert!(
            matches!(refused, Err(Error::IssueNotParked { .. })),
            "{refused:?}"
        );
        if records_the_end {
            assert_eq!(tracker.end_parks_whose_time_is_up(at(60)).unwrap(), [KEY]);
            assert!(
                tracker
                    .end_parks_whose_time_is_up(at(61))
                    .unwrap()
                    .is_empty()
            );
        }
        assert_eq!(claimed(&mut tracker, &[KEY], 61).unwrap(), KEY);
    }
}

#[test]
fn parking_again_replaces_the_length_and_the_reason() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    park(&mut tracker, Some(60), 1);
    let owner = Acting::new("owner", "I work on it myself").unwrap();
    let mut tracker = tracker.acting(&owner);
    park(&mut tracker, None, 2);
    let standing = tracker.parked_issues(at(600)).unwrap();
    assert_eq!(standing.len(), 1);
    assert_eq!(standing[0].why, "I work on it myself");
    assert_eq!((standing[0].at, standing[0].until), (at(2), None));
}

#[test]
fn every_way_to_get_a_unit_ends_the_park_and_leaves_an_ordinary_unit() {
    type Adds = fn(&mut Tracker<'_>);
    let ways: [Adds; 3] = [
        |tracker| {
            let new = NewUnit {
                title: "Fold the map",
                kind: "issue",
                ..NewUnit::default()
            };
            tracker.ensure_outside(KEY, &new, at(2)).unwrap();
        },
        |tracker| {
            let entry = serde_json::json!({"title": "Fold it", "key": KEY});
            let plan: [PlanEntry; 1] = [serde_json::from_value(entry).unwrap()];
            tracker.preview_plan(&plan, at(2)).unwrap();
            assert_eq!(parked(tracker, 2), [KEY], "a preview changes nothing");
            tracker.add_plan(&plan, at(2)).unwrap();
        },
        |tracker| {
            let ttl = SignedDuration::from_mins(5);
            let named = [Outside::new(KEY, "Fold the map", "issue")];
            let claim = tracker.claim_outside("owner", ttl, at(2), &named);
            let claim = claim.unwrap().unwrap();
            tracker
                .release(claim.unit.id, claim.attempt, "", at(2))
                .unwrap();
        },
    ];
    for add in ways {
        let (_dir, mut store) = opened();
        let mut tracker = Tracker::new(&mut store).with_parked_issues(true);
        park(&mut tracker, None, 1);
        add(&mut tracker);
        assert!(parked(&tracker, 2).is_empty());
        drop(tracker);
        let under = tracker::under_key(store.sql().unwrap(), KEY, at(2)).unwrap();
        assert!(matches!(under, UnderKey::Claimable(_)), "{under:?}");
        let mut tracker = Tracker::new(&mut store);
        tracker.drop_unit(UnitId(1), "", at(3)).unwrap();
        assert_eq!(claimed(&mut tracker, &[KEY], 4).unwrap(), KEY);
    }
}

#[test]
fn an_issue_whose_unit_was_added_meanwhile_has_the_unit_parked_but_for_no_length() {
    let (_dir, mut store) = opened();
    let mut tracker = Tracker::new(&mut store);
    let new = NewUnit {
        title: "Fold the map",
        kind: "issue",
        ..NewUnit::default()
    };
    let id = tracker.ensure(KEY, &new, at(1)).unwrap().id();
    let refused = tracker.park_issue(KEY, Some(at(9)), at(2));
    assert!(
        matches!(refused, Err(Error::UnitParkedForALength(unit)) if unit == id),
        "{refused:?}"
    );
    for (moved, state) in [
        (tracker.park_issue(KEY, None, at(2)), "parked"),
        (tracker.unpark_issue(KEY, at(3)), "queued"),
    ] {
        assert!(
            matches!(&moved, Ok(UnitOrParkedIssue::Unit(unit)) if unit.id == id && unit.state.to_string() == state),
            "{moved:?}"
        );
    }
    assert!(parked(&tracker, 3).is_empty());
}

#[test]
fn the_history_keeps_who_parked_an_issue_and_how_it_came_back() {
    let (_dir, mut store) = opened();
    let overseer = Acting::new("overseer-1", "it waits for tomorrow").unwrap();
    let mut tracker = Tracker::new(&mut store).acting(&overseer);
    park(&mut tracker, Some(60), 1);
    tracker.end_parks_whose_time_is_up(at(60)).unwrap();
    let moves = store.transitions("parked_issue", 1).unwrap();
    let told: Vec<_> = moves
        .iter()
        .map(|moved| {
            (
                moved.event.as_str(),
                moved.actor.as_str(),
                moved.note.as_str(),
            )
        })
        .collect();
    assert_eq!(
        told,
        [
            ("park", "overseer-1", "it waits for tomorrow"),
            ("time_is_up", "tracker", "")
        ]
    );
}
