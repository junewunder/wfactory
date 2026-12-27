#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::Timestamp;
use machines::unit::State;
use store::Store;
use tracker::{
    Acting, ClaimHours, Error, Grantable, Only, RunId, Runs, StopTime, Tracker, UnitId, Up,
};

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_700_000_000 + second).unwrap()
}

fn overseer() -> Acting {
    Acting::new("overseer-1", "it is no longer wanted").unwrap()
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), uuid::Uuid::nil()).unwrap();
    (dir, store)
}

fn open(store: &mut Store, second: i64) -> RunId {
    let up = Up {
        lanes: Some(2),
        until: StopTime::At(at(1000)),
        only: Only::Labels(vec![String::from("docs"), String::from("api")]),
        ..Up::default()
    };
    Runs::new(store).up(&up, at(second)).unwrap().run.id
}

fn close(store: &mut Store, second: i64) {
    let mut runs = Runs::new(store);
    let run = runs.open_run().unwrap().unwrap();
    assert!(runs.close(&run, || at(second)).unwrap());
}

fn drop_as_overseer(store: &mut Store, unit: UnitId) -> Result<State, Error> {
    Tracker::new(store)
        .acting(&overseer())
        .drop_unit(unit, "not wanted", at(50))
        .map(|unit| unit.state)
}

fn missing(refused: Error) -> Vec<Grantable> {
    match refused {
        Error::NotGranted(refused) => refused.missing,
        other => panic!("{other}"),
    }
}

#[test]
fn a_drop_for_the_owner_needs_a_grant_in_the_open_run_and_the_next_run_starts_with_none() {
    let (_dir, mut store) = store();
    let mut tracker = Tracker::new(&mut store);
    let first = tracker.add("first", "", "unit", at(0)).unwrap();
    let second = tracker.add("second", "", "unit", at(0)).unwrap();
    for second in [0, 10] {
        open(&mut store, second);
        close(&mut store, second + 5);
    }
    let third = open(&mut store, 20);
    assert_eq!(third, RunId(3));

    let refused = drop_as_overseer(&mut store, first).unwrap_err();
    assert!(
        refused.to_string().contains("`grant 3 drop --note WHY`"),
        "{refused}"
    );
    let (unit, transitions) = Tracker::new(&mut store).show(first).unwrap();
    assert_eq!((unit.state, transitions.len()), (State::Queued, 0));

    let mut runs = Runs::new(&mut store);
    runs.grant(third, Grantable::LaterStop, "finish it", at(30))
        .unwrap();
    assert_eq!(
        missing(drop_as_overseer(&mut store, first).unwrap_err()),
        [Grantable::Drop]
    );
    Runs::new(&mut store)
        .grant(third, Grantable::Drop, "clear the pile", at(30))
        .unwrap();
    assert_eq!(drop_as_overseer(&mut store, first).unwrap(), State::Dropped);

    close(&mut store, 60);
    assert!(matches!(
        drop_as_overseer(&mut store, second),
        Err(Error::DropWithNoRunOpen(_))
    ));
    assert_eq!(open(&mut store, 70), RunId(4));
    assert_eq!(
        missing(drop_as_overseer(&mut store, second).unwrap_err()),
        [Grantable::Drop]
    );
}

#[test]
fn an_up_for_the_owner_needs_a_grant_only_for_a_later_stop_or_other_work() {
    let labels = |only: &[&str]| Only::Labels(only.iter().map(ToString::to_string).collect());
    let until = |until| Up {
        until,
        ..Up::default()
    };
    let only = |only| Up {
        only,
        ..Up::default()
    };
    let mine = Up {
        mine: Some(true),
        ..Up::default()
    };
    let kinds = Up {
        lanes: Some(2),
        kinds: Some(vec![String::from("issues"); 2]),
        ..Up::default()
    };
    let lanes = Up {
        lanes: Some(5),
        ..Up::default()
    };
    let both = Up {
        until: StopTime::Clear,
        only: Only::Every,
        ..Up::default()
    };
    let (later, wider) = (Grantable::LaterStop, Grantable::WiderRun);
    for (up, seconds, needs) in [
        (Up::default(), 10, &[][..]),
        (lanes, 10, &[]),
        (until(StopTime::At(at(1000))), 10, &[]),
        (until(StopTime::At(at(500))), 10, &[]),
        (only(labels(&["api", "docs"])), 10, &[]),
        (until(StopTime::At(at(1001))), 10, &[later]),
        (until(StopTime::Clear), 10, &[later]),
        (Up::default(), 1001, &[later]),
        (only(labels(&["docs"])), 10, &[wider]),
        (only(Only::Every), 10, &[wider]),
        (mine, 10, &[wider]),
        (kinds, 10, &[wider]),
        (both, 10, &[later, wider]),
    ] {
        let (_dir, mut store) = store();
        let run = open(&mut store, 0);
        let before = Runs::new(&mut store).get(run).unwrap();
        for need in needs {
            let refused = Runs::new(&mut store)
                .acting(&overseer())
                .up(&up, at(seconds))
                .unwrap_err();
            assert!(missing(refused).contains(need), "{up:?}");
            let mut runs = Runs::new(&mut store);
            assert_eq!(runs.get(run).unwrap(), before, "{up:?}");
            runs.grant(run, *need, "the owner agrees", at(5)).unwrap();
        }
        let mut runs = Runs::new(&mut store).acting(&overseer());
        runs.up(&up, at(seconds))
            .unwrap_or_else(|error| panic!("{up:?}: {error}"));
    }
}

#[test]
fn lanes_past_the_ones_the_owner_gave_a_kind_need_the_wider_run_grant() {
    let lanes = |lanes| Up {
        lanes: Some(lanes),
        ..Up::default()
    };
    for (named, opened, asked, refused) in [
        (1, 1, 2, true),
        (2, 1, 3, true),
        (1, 2, 3, true),
        (2, 1, 2, false),
        (2, 2, 1, false),
        (1, 3, 2, false),
        (1, 2, 2, false),
        (0, 1, 2, false),
    ] {
        let case = format!("{named} named, {opened} open, {asked} asked");
        let (_dir, mut store) = store();
        let mut runs = Runs::new(&mut store);
        let by_kind = Up {
            kinds: Some(vec![String::from("review"); named]),
            ..lanes(opened)
        };
        let before = runs.up(&by_kind, at(0)).unwrap().run;
        if refused {
            let mut runs = Runs::new(&mut store).acting(&overseer());
            let error = runs.up(&lanes(asked), at(10)).unwrap_err();
            assert_eq!(missing(error), [Grantable::WiderRun], "{case}");
            let mut runs = Runs::new(&mut store);
            assert_eq!(runs.get(before.id).unwrap(), before, "{case}");
            runs.grant(before.id, Grantable::WiderRun, "the owner agrees", at(5))
                .unwrap();
        }
        let mut runs = Runs::new(&mut store).acting(&overseer());
        let after = runs
            .up(&lanes(asked), at(10))
            .unwrap_or_else(|error| panic!("{case}: {error}"));
        assert_eq!(after.run.lanes, asked, "{case}");
    }
}

#[test]
fn a_run_with_no_stop_time_may_be_given_one_without_a_grant() {
    let (_dir, mut store) = store();
    let up = Up {
        lanes: Some(1),
        ..Up::default()
    };
    Runs::new(&mut store).up(&up, at(0)).unwrap();
    let up = Up {
        until: StopTime::At(at(500)),
        ..Up::default()
    };
    let mut runs = Runs::new(&mut store).acting(&overseer());
    assert_eq!(runs.up(&up, at(1)).unwrap().run.until, Some(at(500)));
}

#[test]
fn only_the_owner_grants_with_a_reason_in_a_run_that_has_not_ended() {
    let (_dir, mut store) = store();
    let ended = open(&mut store, 0);
    close(&mut store, 5);
    let run = open(&mut store, 10);
    let mut grant = |acting: &Acting, run, note| {
        Runs::new(&mut store)
            .acting(acting)
            .grant(run, Grantable::Drop, note, at(20))
    };
    let owner = Acting::default();
    assert!(matches!(
        grant(&overseer(), run, "mine now"),
        Err(Error::OnlyTheOwnerGrants(_))
    ));
    assert!(matches!(
        grant(&owner, run, " "),
        Err(Error::GrantWithoutReason)
    ));
    assert!(matches!(
        grant(&owner, ended, "why"),
        Err(Error::GrantInEndedRun(_))
    ));
    assert!(matches!(
        grant(&owner, RunId(9), "why"),
        Err(Error::NoSuchRun(_))
    ));
    let granted = grant(&owner, run, "why").unwrap();
    assert_eq!(Runs::new(&mut store).grants().unwrap(), [granted]);
}

#[test]
fn an_up_for_the_owner_may_give_a_run_hours_but_needs_a_grant_to_change_or_drop_them() {
    let (_dir, mut store) = store();
    let run = open(&mut store, 0);
    let mut runs = Runs::new(&mut store).acting(&overseer());
    let up = |hours| Up {
        hours,
        ..Up::default()
    };
    let within = |hours: &str| ClaimHours::Within(hours.parse().unwrap());
    runs.up(&up(within("22:00-08:00")), at(1)).unwrap();
    runs.up(&up(within("22:00-08:00")), at(2)).unwrap();
    for other in [within("18:00-08:00"), ClaimHours::AllDay] {
        let refused = runs.up(&up(other), at(3)).unwrap_err();
        assert_eq!(missing(refused), [Grantable::WiderRun]);
    }
    let kept = runs.get(run).unwrap().hours;
    assert_eq!(kept, Some("22:00-08:00".parse().unwrap()));
}
