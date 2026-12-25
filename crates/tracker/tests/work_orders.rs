#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Barrier};

use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use serde_json::json;
use store::Store;
use tracker::{Ensured, Error, LabelChange, LabelFilter, NewUnit, Tracker, UnitId, Wait};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_secs(60);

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

fn unit<'a>(title: &'a str) -> NewUnit<'a> {
    NewUnit {
        title,
        kind: "unit",
        ..NewUnit::default()
    }
}

fn labelled(tracker: &mut Tracker<'_>, title: &str, labels: &[&str]) -> UnitId {
    let labels: Vec<String> = labels.iter().map(|label| (*label).to_owned()).collect();
    tracker
        .add_unit(
            &NewUnit {
                labels: &labels,
                ..unit(title)
            },
            at(0),
        )
        .unwrap()
}

fn filter(only: &[&str], not: &[&str]) -> LabelFilter {
    LabelFilter {
        only: only.iter().map(|label| (*label).to_owned()).collect(),
        not: not.iter().map(|label| (*label).to_owned()).collect(),
    }
}

#[derive(Debug, PartialEq, Deserialize)]
struct Move {
    character: String,
    frames: Frames,
}

#[derive(Debug, PartialEq, Deserialize)]
struct Frames {
    startup: u32,
}

#[test]
fn a_payload_reaches_the_program_typed() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let payload = json!({"character": "mage", "frames": {"startup": 7}});
    let id = tracker
        .add_unit(
            &NewUnit {
                payload: Some(&payload),
                ..unit("fireball")
            },
            at(0),
        )
        .unwrap();
    let claim = tracker.claim("lane", TTL, at(1)).unwrap().unwrap();
    assert_eq!(claim.unit.id, id);
    assert_eq!(
        claim.unit.payload::<Move>().unwrap(),
        Move {
            character: String::from("mage"),
            frames: Frames { startup: 7 }
        }
    );
}

#[test]
fn a_payload_that_does_not_fit_names_the_field() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let wrong_type = json!({"character": "mage", "frames": {"startup": "fast"}});
    let missing = json!({"character": "mage"});
    for (payload, field, why) in [
        (&wrong_type, "frames.startup", "invalid type"),
        (&missing, ".", "missing field `frames`"),
    ] {
        let id = tracker
            .add_unit(
                &NewUnit {
                    payload: Some(payload),
                    ..unit("fireball")
                },
                at(0),
            )
            .unwrap();
        let (shown, _) = tracker.show(id).unwrap();
        let misfit = shown.payload::<Move>().unwrap_err();
        assert_eq!(misfit.unit, id);
        assert_eq!(misfit.field, field);
        assert!(misfit.why.contains(why), "{misfit}");
        assert!(misfit.expected.ends_with("Move"), "{misfit}");
        assert!(misfit.to_string().contains(field), "{misfit}");
    }
}

#[test]
fn a_unit_added_without_a_payload_carries_null() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add_unit(&unit("plain"), at(0)).unwrap();
    let (shown, _) = tracker.show(id).unwrap();
    assert_eq!(shown.payload, serde_json::Value::Null);
    assert_eq!(shown.payload::<Option<Move>>().unwrap(), None);
    assert_eq!((shown.key, shown.priority), (None, 0));
    assert!(shown.labels.is_empty());
}

#[test]
fn ensure_adds_once_across_two_racing_callers() {
    let db = Db::new();
    drop(db.store());
    let racers = 8;
    let barrier = Arc::new(Barrier::new(racers));
    let handles: Vec<_> = (0..racers)
        .map(|_| {
            let path = db.path.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let mut store = Store::open(&path, Uuid::from_u128(1)).unwrap();
                barrier.wait();
                Tracker::new(&mut store)
                    .ensure("mage/fireball", &unit("fireball"), at(0))
                    .unwrap()
            })
        })
        .collect();
    let ensured: Vec<Ensured> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();
    let added: Vec<UnitId> = ensured
        .iter()
        .filter_map(|ensured| match ensured {
            Ensured::Added(id) => Some(*id),
            Ensured::Exists(_) => None,
        })
        .collect();
    assert_eq!(added.len(), 1, "{ensured:?}");
    assert!(ensured.iter().all(|ensured| ensured.id() == added[0]));
    let mut store = db.store();
    let units = Tracker::new(&mut store).list(None).unwrap();
    assert_eq!(units.len(), 1);
    assert_eq!(units[0].key.as_deref(), Some("mage/fireball"));
}

#[test]
fn ensure_adds_again_once_the_earlier_unit_is_done_or_dropped() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let first = tracker
        .ensure("mage/fireball", &unit("fireball"), at(0))
        .unwrap()
        .id();
    let again = tracker
        .ensure("mage/fireball", &unit("fireball again"), at(1))
        .unwrap();
    assert!(
        matches!(&again, Ensured::Exists(existing) if existing.id == first && existing.title == "fireball")
    );
    let claim = tracker.claim("lane", TTL, at(2)).unwrap().unwrap();
    tracker.finish(first, claim.attempt, "", at(3)).unwrap();
    let second = tracker
        .ensure("mage/fireball", &unit("fireball, round two"), at(4))
        .unwrap();
    let Ensured::Added(second) = second else {
        panic!("{second:?}");
    };
    assert_ne!(second, first);
    tracker.drop_unit(second, "", at(5)).unwrap();
    let third = tracker
        .ensure("mage/fireball", &unit("fireball, round three"), at(6))
        .unwrap();
    assert!(matches!(third, Ensured::Added(id) if id != second));
    assert!(matches!(
        tracker.ensure("", &unit("no key"), at(7)),
        Err(Error::EmptyKey)
    ));
}

#[test]
fn a_unit_stuck_or_parked_under_a_key_is_found_again_not_added_twice() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let first = tracker
        .ensure("game/fn-ptrs", &unit("fn ptrs"), at(0))
        .unwrap()
        .id();
    tracker.park(first, "later", at(1)).unwrap();
    let again = tracker
        .ensure("game/fn-ptrs", &unit("fn ptrs"), at(2))
        .unwrap();
    assert_eq!(again.id(), first);
    assert!(matches!(again, Ensured::Exists(_)));
}

#[test]
fn claiming_takes_the_highest_priority_first_then_the_oldest() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let old = tracker.add_unit(&unit("old"), at(0)).unwrap();
    let urgent = tracker
        .add_unit(
            &NewUnit {
                priority: 5,
                ..unit("urgent")
            },
            at(1),
        )
        .unwrap();
    let newer = tracker.add_unit(&unit("newer"), at(2)).unwrap();
    let fix = tracker
        .add_unit(&unit("the fix that unblocks"), at(3))
        .unwrap();
    assert_eq!(tracker.prioritize(fix, 9, at(3)).unwrap().priority, 9);
    let order: Vec<UnitId> = (0..4)
        .map(|_| tracker.claim("lane", TTL, at(4)).unwrap().unwrap().unit.id)
        .collect();
    assert_eq!(order, vec![fix, urgent, old, newer]);
    assert!(matches!(
        tracker.prioritize(UnitId(99), 1, at(4)),
        Err(Error::NoSuchUnit(_))
    ));
}

#[test]
fn a_negative_priority_waits_behind_the_rest() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let later = tracker
        .add_unit(
            &NewUnit {
                priority: -1,
                ..unit("whenever")
            },
            at(0),
        )
        .unwrap();
    let now = tracker.add_unit(&unit("now"), at(1)).unwrap();
    assert_eq!(
        tracker
            .list(None)
            .unwrap()
            .iter()
            .map(|unit| unit.id)
            .collect::<Vec<_>>(),
        vec![now, later]
    );
    assert_eq!(
        tracker.claim("lane", TTL, at(2)).unwrap().unwrap().unit.id,
        now
    );
}

#[test]
fn a_lane_with_only_never_claims_a_unit_without_one_of_its_labels() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let plain = labelled(&mut tracker, "plain", &[]);
    let cpu = labelled(&mut tracker, "cpu", &["cpu"]);
    let gpu = labelled(&mut tracker, "gpu", &["gpu", "big"]);
    let mut gpu_lane = Tracker::new(&mut store).with_labels(filter(&["gpu", "tpu"], &[]));
    assert_eq!(
        gpu_lane
            .claim("gpu-lane", TTL, at(1))
            .unwrap()
            .unwrap()
            .unit
            .id,
        gpu
    );
    assert_eq!(
        gpu_lane.claim("gpu-lane", TTL, at(1)).unwrap(),
        Err(Wait::OnlyOtherLabels { queued: 2 })
    );
    let mut plain_lane = Tracker::new(&mut store).with_labels(filter(&[], &["gpu", "cpu"]));
    assert_eq!(
        plain_lane
            .claim("plain-lane", TTL, at(1))
            .unwrap()
            .unwrap()
            .unit
            .id,
        plain
    );
    assert_eq!(
        plain_lane.claim("plain-lane", TTL, at(1)).unwrap(),
        Err(Wait::OnlyOtherLabels { queued: 1 })
    );
    let mut any_lane = Tracker::new(&mut store);
    assert_eq!(
        any_lane.claim("any", TTL, at(1)).unwrap().unwrap().unit.id,
        cpu
    );
    assert_eq!(any_lane.claim("any", TTL, at(1)).unwrap(), Err(Wait::Empty));
}

#[test]
fn a_lane_with_only_is_blocked_not_idle_when_its_own_label_waits_on_a_need() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let first = labelled(&mut tracker, "first", &["gpu"]);
    let needs = [tracker::On::Unit(first)];
    let labels = [String::from("gpu")];
    tracker
        .add_unit(
            &NewUnit {
                needs: &needs,
                labels: &labels,
                ..unit("second")
            },
            at(0),
        )
        .unwrap();
    labelled(&mut tracker, "other", &["cpu"]);
    let mut gpu_lane = Tracker::new(&mut store).with_labels(filter(&["gpu"], &[]));
    gpu_lane.claim("gpu-lane", TTL, at(1)).unwrap().unwrap();
    assert_eq!(
        gpu_lane.claim("gpu-lane", TTL, at(1)).unwrap(),
        Err(Wait::Blocked {
            in_flight: 1,
            open_questions: Vec::new(),
        })
    );
}

#[test]
fn held_by_under_a_filter_leaves_out_held_units_outside_it() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let cpu = labelled(&mut tracker, "cpu", &["cpu"]);
    tracker.claim("lane", TTL, at(1)).unwrap().unwrap();
    assert_eq!(tracker.held_by("lane").unwrap()[0].unit.id, cpu);
    let gpu_lane = Tracker::new(&mut store).with_labels(filter(&["gpu"], &[]));
    assert!(gpu_lane.held_by("lane").unwrap().is_empty());
}

#[test]
fn labels_are_added_and_removed_and_list_narrows_to_any_of_them() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let a = labelled(&mut tracker, "a", &["mage"]);
    let b = labelled(&mut tracker, "b", &[]);
    labelled(&mut tracker, "c", &["rogue"]);
    let changed = tracker
        .label(
            b,
            &[
                LabelChange::Add(String::from("mage")),
                LabelChange::Add(String::from("big")),
                LabelChange::Remove(String::from("absent")),
            ],
        )
        .unwrap();
    assert_eq!(
        changed.labels,
        vec![String::from("big"), String::from("mage")]
    );
    let changed = tracker
        .label(b, &[LabelChange::Remove(String::from("big"))])
        .unwrap();
    assert_eq!(changed.labels, vec![String::from("mage")]);
    let listed: Vec<UnitId> = tracker
        .list_labelled(None, &[String::from("mage")])
        .unwrap()
        .iter()
        .map(|unit| unit.id)
        .collect();
    assert_eq!(listed, vec![a, b]);
    assert!(matches!(
        tracker.label(a, &[LabelChange::Add(String::from("Big Box"))]),
        Err(Error::BadLabelName(_))
    ));
    let bad = [String::from("UPPER")];
    assert!(matches!(
        tracker.add_unit(
            &NewUnit {
                labels: &bad,
                ..unit("d")
            },
            at(0)
        ),
        Err(Error::BadLabelName(_))
    ));
    assert_eq!(
        "+gpu".parse::<LabelChange>(),
        Ok(LabelChange::Add(String::from("gpu")))
    );
    assert_eq!(
        "-gpu".parse::<LabelChange>(),
        Ok(LabelChange::Remove(String::from("gpu")))
    );
    assert!("gpu".parse::<LabelChange>().is_err());
    assert!("+GPU".parse::<LabelChange>().is_err());
}
