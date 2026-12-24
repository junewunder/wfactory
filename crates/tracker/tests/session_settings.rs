#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::Timestamp;
use store::Store;
use tracker::{
    Acting, ClearedSettings, Effort, Error, NewSetting, Runs, SetFor, SettingValue, Tracker,
    UnitId, Up, session_settings,
};

fn one_lane() -> Up {
    Up {
        lanes: Some(1),
        ..Up::default()
    }
}

fn now() -> Timestamp {
    Timestamp::from_second(1_700_000_000).unwrap()
}

fn effort(worker: Option<&str>, effort: Effort) -> NewSetting {
    NewSetting {
        worker: worker.map(str::to_owned),
        value: SettingValue::Effort(effort),
    }
}

fn store() -> (tempfile::TempDir, Store, UnitId) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("state.db"), uuid::Uuid::nil()).unwrap();
    let unit = Tracker::new(&mut store)
        .add("say hello", "", "unit", now())
        .unwrap();
    (dir, store, unit)
}

fn runs(store: &mut Store) -> Runs<'_> {
    Runs::new(store).acting(&Acting::new("overseer-1", "a hard one").unwrap())
}

#[test]
fn a_setting_for_the_sessions_worker_comes_before_one_for_every_worker_at_the_same_place_only() {
    let (_dir, mut store, id) = store();
    let kind = SetFor::Kind("unit");
    let new = [
        effort(None, Effort::Low),
        effort(Some("codex"), Effort::Max),
    ];
    runs(&mut store).set(kind, &new, now()).unwrap();
    let (unit, _) = Tracker::new(&mut store).show(id).unwrap();
    let at = |store: &Store, worker: &str| {
        session_settings(store.sql().unwrap(), &unit, worker)
            .unwrap()
            .effort()
    };
    assert_eq!(at(&store, "codex"), Some(Effort::Max));
    assert_eq!(at(&store, "default"), Some(Effort::Low));

    let narrower = [effort(None, Effort::Medium)];
    runs(&mut store)
        .set(SetFor::Unit(id), &narrower, now())
        .unwrap();
    assert_eq!(at(&store, "codex"), Some(Effort::Medium));

    let only_codex = ClearedSettings {
        worker: Some("codex"),
        ..ClearedSettings::default()
    };
    let left = runs(&mut store).clear(kind, only_codex).unwrap().after;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].worker, None);
}

#[test]
fn a_units_setting_is_gone_once_the_unit_is_and_none_is_taken_for_it_after() {
    let (_dir, mut store, id) = store();
    let of = SetFor::Unit(id);
    let low = [effort(None, Effort::Low)];
    let changed = runs(&mut store).set(of, &low, now()).unwrap();
    assert_eq!(
        (changed.after[0].by.as_str(), changed.after[0].why.as_str()),
        ("overseer-1", "a hard one")
    );
    Tracker::new(&mut store).drop_unit(id, "", now()).unwrap();
    assert_eq!(runs(&mut store).settings().unwrap(), []);
    let refused = runs(&mut store).set(of, &low, now());
    assert!(
        matches!(refused, Err(Error::SettingForEndedUnit { .. })),
        "{refused:?}"
    );
}

#[test]
fn a_run_must_be_open_and_a_reason_given() {
    let (_dir, mut store, _) = store();
    let low = [effort(None, Effort::Low)];
    let refused = runs(&mut store).set(SetFor::OpenRun, &low, now());
    assert!(matches!(refused, Err(Error::NoOpenRun)), "{refused:?}");
    Runs::new(&mut store).up(&one_lane(), now()).unwrap();
    let refused = Runs::new(&mut store).set(SetFor::OpenRun, &low, now());
    assert!(
        matches!(refused, Err(Error::SettingWithoutReason)),
        "{refused:?}"
    );
}
