#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use store::{NewIds, Store};
use tracker::{
    Acting, ClaimHours, Effort, Error, NewQueueCap, NewSetting, Only, PassedVariables, Run, RunId,
    Runs, SettingValue, StopTime, Up,
};
use uuid::Uuid;

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    (dir, store)
}

fn owner() -> Acting {
    Acting::new("owner", "the plan runs low").unwrap()
}

fn effort(worker: Option<&str>, effort: Effort) -> NewSetting {
    NewSetting {
        worker: worker.map(str::to_owned),
        value: SettingValue::Effort(effort),
    }
}

fn pause_below(percent: u32) -> NewSetting {
    NewSetting {
        worker: None,
        value: SettingValue::PauseBelow {
            percent,
            provider: None,
        },
    }
}

fn a_full_up() -> Up {
    Up {
        lanes: Some(2),
        kinds: Some(vec![String::from("issues"), String::from("docs")]),
        only: Only::Labels(vec![String::from("night")]),
        mine: Some(true),
        until: StopTime::At(at(60)),
        until_empty: Some(true),
        hours: ClaimHours::Within("22:00-08:00".parse().unwrap()),
        queue_cap: NewQueueCap::Runs(14.try_into().unwrap()),
        grace: Some(SignedDuration::from_mins(45)),
        stack_lander: Some(true),
        session_settings: vec![effort(Some("codex"), Effort::High), pause_below(20)],
        ..Up::default()
    }
}

fn variables() -> PassedVariables {
    PassedVariables {
        kept: BTreeMap::from([(String::from("TOY_MODEL"), String::from("one"))]),
        only_named: vec![String::from("TOY_TOKEN")],
    }
}

fn ran_and_was_downed_now(store: &mut Store) -> Run {
    let acting = owner();
    let mut runs = Runs::new(store).acting(&acting).passing(variables());
    let run = runs.up(&a_full_up(), at(0)).unwrap().run;
    let downed = runs.down(Some(SignedDuration::ZERO), at(30)).unwrap();
    assert!(runs.close(&downed, || at(31)).unwrap());
    run
}

fn settings_of(store: &mut Store, run: RunId) -> Vec<(Option<String>, String)> {
    let settings = Runs::new(store).settings_of(run).unwrap();
    settings
        .into_iter()
        .map(|setting| (setting.worker, setting.value.shown()))
        .collect()
}

#[test]
fn a_run_like_the_last_has_all_it_was_started_with_but_its_stop_time_and_claims() {
    let (_dir, mut store) = store();
    let first = ran_and_was_downed_now(&mut store);
    let last = Runs::new(&mut store).last_run().unwrap();
    assert_eq!(last.variables, Some(variables()));
    let like = Up {
        like_last: Some(first.id),
        ..Up::default()
    };
    let opened = Runs::new(&mut store).up(&like, at(1440)).unwrap();
    assert!(opened.new);
    let expected = Run {
        id: opened.run.id,
        started_at: at(1440),
        upped_at: at(1440),
        until: None,
        ..first
    };
    assert_eq!(opened.run, expected);
    assert_eq!(opened.run.stops_claiming(1, at(2000)), None);
    assert_eq!(
        settings_of(&mut store, opened.run.id),
        [
            (None, String::from("20%")),
            (Some(String::from("codex")), String::from("high"))
        ]
    );
}

#[test]
fn an_option_beside_the_last_run_replaces_only_its_own_part() {
    let (_dir, mut store) = store();
    let first = ran_and_was_downed_now(&mut store);
    let acting = owner();
    let like = Up {
        like_last: Some(first.id),
        until: StopTime::At(at(2000)),
        only: Only::Every,
        mine: Some(false),
        stack_lander: Some(false),
        session_settings: vec![effort(None, Effort::Low)],
        ..Up::default()
    };
    let opened = Runs::new(&mut store)
        .acting(&acting)
        .up(&like, at(1440))
        .unwrap();
    let expected = Run {
        id: opened.run.id,
        started_at: at(1440),
        upped_at: at(1440),
        until: Some(at(2000)),
        only: Vec::new(),
        mine: false,
        stack_lander: false,
        ..first
    };
    assert_eq!(opened.run, expected);
    assert_eq!(
        settings_of(&mut store, opened.run.id),
        [(None, String::from("20%")), (None, String::from("low"))],
        "an effort for every worker takes the place of one worker's too"
    );
}

#[test]
fn a_run_like_the_last_is_refused_beside_an_open_run_without_an_ended_one_or_after_another() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let like = |last| Up {
        like_last: Some(RunId(last)),
        ..Up::default()
    };
    assert!(matches!(
        runs.up(&like(1), at(0)),
        Err(Error::NoRunToStartLike)
    ));
    let one_lane = Up {
        lanes: Some(1),
        ..Up::default()
    };
    for _ in 0..2 {
        let run = runs.up(&one_lane, at(0)).unwrap().run;
        assert!(matches!(
            runs.up(&like(1), at(1)),
            Err(Error::LikeLastBesideAnOpenRun(open)) if open == run.id
        ));
        assert!(runs.close(&run, || at(2)).unwrap());
    }
    assert!(matches!(
        runs.up(&like(1), at(3)),
        Err(Error::NoLongerTheLastRun(RunId(1)))
    ));
    assert_eq!(runs.open_run().unwrap(), None);
    let of_an_older_build = runs.last_run().unwrap();
    assert_eq!(of_an_older_build.variables, None);
}

#[test]
fn a_restored_store_leaves_out_the_stack_lander_of_the_run_before_and_keeps_that_of_one_since() {
    let (dir, mut store) = store();
    ran_and_was_downed_now(&mut store);
    assert!(
        !Runs::new(&mut store)
            .last_run()
            .unwrap()
            .leaves_a_stack_lander
    );
    drop(store);
    let copy = dir.path().join("restored.db");
    let ids = NewIds {
        store: None,
        sessions_from: Uuid::from_u128(2),
    };
    store::restore_copy(&dir.path().join("state.db"), &copy, &[], ids).unwrap();
    let mut store = Store::open(&copy, Uuid::from_u128(1)).unwrap();
    let last = Runs::new(&mut store).last_run().unwrap();
    assert!(last.leaves_a_stack_lander && !last.starts_from.stack_lander);
    ran_and_was_downed_now(&mut store);
    let last = Runs::new(&mut store).last_run().unwrap();
    assert!(!last.leaves_a_stack_lander && last.starts_from.stack_lander);
}
