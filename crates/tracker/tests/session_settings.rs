#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::Timestamp;
use store::Store;
use tracker::{
    Acting, ClearedSettings, Effort, Error, NewSetting, Runs, SetFor, SettingValue, Tracker,
    UnitId, Up, pause_setting, session_settings,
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

fn pause_below(percent: u32, provider: Option<&str>) -> NewSetting {
    NewSetting {
        worker: None,
        value: SettingValue::PauseBelow {
            percent,
            provider: provider.map(str::to_owned),
        },
    }
}

fn pause_shown(store: &Store, provider: &str) -> Option<String> {
    pause_setting(store.sql().unwrap(), provider, None)
        .unwrap()
        .map(|setting| setting.value.shown())
}

#[test]
fn a_pause_level_is_cleared_for_one_provider_or_all_and_ends_with_its_run() {
    let (_dir, mut store, _) = store();
    Runs::new(&mut store).up(&one_lane(), now()).unwrap();
    let both = [
        pause_below(30, None),
        pause_below(0, Some("codex")),
        effort(None, Effort::Low),
    ];
    let set = |store: &mut Store| {
        runs(store).set(SetFor::OpenRun, &both, now()).unwrap();
    };
    set(&mut store);
    assert_eq!(pause_shown(&store, "claude").as_deref(), Some("30%"));
    assert_eq!(pause_shown(&store, "codex").as_deref(), Some("0%"));

    let codex = ClearedSettings {
        provider: Some("codex"),
        ..ClearedSettings::default()
    };
    let left = runs(&mut store).clear(SetFor::OpenRun, codex).unwrap();
    assert_eq!(left.after.len(), 2);
    assert_eq!(pause_shown(&store, "codex").as_deref(), Some("30%"));

    set(&mut store);
    let every_level = ClearedSettings {
        pause_below: true,
        ..ClearedSettings::default()
    };
    let left = runs(&mut store)
        .clear(SetFor::OpenRun, every_level)
        .unwrap()
        .after;
    assert_eq!(left.len(), 1, "the effort stays: {left:?}");

    set(&mut store);
    let run = Runs::new(&mut store).down(None, now()).unwrap();
    assert!(Runs::new(&mut store).close(&run, now).unwrap());
    Runs::new(&mut store).up(&one_lane(), now()).unwrap();
    assert_eq!(pause_shown(&store, "claude"), None);
}

#[test]
fn a_pause_level_and_a_worker_are_kept_where_a_wf_from_before_them_does_not_look_for_settings() {
    let (_dir, mut store, _) = store();
    Runs::new(&mut store).up(&one_lane(), now()).unwrap();
    let worker = NewSetting {
        worker: None,
        value: SettingValue::UseWorker(String::from("codex")),
    };
    let new = [pause_below(30, None), worker];
    let set = runs(&mut store).set(SetFor::OpenRun, &new, now()).unwrap();
    assert_eq!(set.after.len(), 2);
    let read_by_it: i64 = store
        .sql()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM meta WHERE key GLOB 'setting/*'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(read_by_it, 0);
}

#[test]
fn up_sets_what_it_names_for_its_own_run_and_a_refused_value_opens_none() {
    let (_dir, mut store, _) = store();
    let up = |settings: &[NewSetting]| Up {
        session_settings: settings.to_vec(),
        ..one_lane()
    };
    let bad = NewSetting {
        worker: None,
        value: SettingValue::Model(String::from("two words")),
    };
    let low = effort(None, Effort::Low);
    let refused = runs(&mut store).up(&up(&[low.clone(), bad]), now());
    assert!(
        matches!(refused, Err(Error::BadModelName(_))),
        "{refused:?}"
    );
    let refused = Runs::new(&mut store).up(&up(std::slice::from_ref(&low)), now());
    assert!(
        matches!(refused, Err(Error::SettingWithoutReason)),
        "{refused:?}"
    );
    assert_eq!(runs(&mut store).open_run().unwrap(), None);

    let opened = runs(&mut store).up(&up(&[low]), now()).unwrap();
    assert_eq!(opened.session_settings[0].value.shown(), "low");
    let codex = effort(Some("codex"), Effort::Max);
    let changed = runs(&mut store).up(&up(&[codex]), now()).unwrap();
    assert_eq!((changed.new, changed.session_settings.len()), (false, 2));

    assert!(runs(&mut store).close(&changed.run, now).unwrap());
    let next = Runs::new(&mut store).up(&one_lane(), now()).unwrap();
    assert_eq!(next.session_settings, []);
}

#[test]
fn a_units_own_pause_level_counts_before_its_kinds_and_that_before_the_runs() {
    let (_dir, mut store, _) = store();
    Runs::new(&mut store).up(&one_lane(), now()).unwrap();
    let id = Tracker::new(&mut store)
        .add("greet", "", "slow", now())
        .unwrap();
    let unit = Tracker::new(&mut store).show(id).unwrap().0;
    let counts = |store: &Store, unit: Option<&tracker::Unit>| {
        pause_setting(store.sql().unwrap(), "claude", unit)
            .unwrap()
            .map(|setting| setting.value.shown())
    };
    for (place, percent) in [
        (SetFor::OpenRun, 8),
        (SetFor::Kind("slow"), 50),
        (SetFor::Unit(id), 0),
    ] {
        let level = [pause_below(percent, None)];
        runs(&mut store).set(place, &level, now()).unwrap();
        let shown = counts(&store, Some(&unit));
        assert_eq!(shown, Some(format!("{percent}%")), "{place:?}");
    }
    assert_eq!(counts(&store, None).as_deref(), Some("8%"));
    let claude = [pause_below(30, Some("claude"))];
    runs(&mut store)
        .set(SetFor::OpenRun, &claude, now())
        .unwrap();
    assert_eq!(counts(&store, Some(&unit)).as_deref(), Some("0%"));
}
