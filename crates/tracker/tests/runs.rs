#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use store::Store;
use tracker::{
    ClaimHours, Error, LabelFilter, NewQueueCap, Only, QueueCap, Runs, StopTime, StopsClaiming,
    Tracker, Up, Wait, Waited,
};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_mins(30);

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    (dir, store)
}

#[test]
fn up_opens_one_run_and_on_an_open_run_changes_it_in_place() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    assert!(matches!(
        runs.up(&Up::default(), at(0)),
        Err(Error::FirstUpNeedsLanes)
    ));
    let opened = runs
        .up(
            &Up {
                lanes: Some(2),
                until: StopTime::At(at(60)),
                ..Up::default()
            },
            at(0),
        )
        .unwrap();
    assert!(opened.new);
    assert_eq!(opened.run.grace, tracker::DEFAULT_GRACE);
    runs.leave_down(opened.run.id, 2, "died twice", || at(5))
        .unwrap();
    assert!(runs.get(opened.run.id).unwrap().left_down.contains_key(&2));
    let changed = runs
        .up(
            &Up {
                lanes: Some(3),
                only: Only::Labels(vec![String::from("docs")]),
                ..Up::default()
            },
            at(10),
        )
        .unwrap();
    assert!(!changed.new);
    assert_eq!(changed.run.id, opened.run.id);
    assert_eq!(
        (
            changed.run.lanes,
            changed.run.until,
            changed.run.only.clone()
        ),
        (3, Some(at(60)), vec![String::from("docs")])
    );
    assert!(
        changed.run.left_down.is_empty(),
        "up again brings back a lane left down"
    );
    assert_eq!(changed.run.stops_claiming(3, at(10)), None);
    assert_eq!(
        changed.run.stops_claiming(4, at(10)),
        Some(StopsClaiming::LaneRemoved)
    );
    assert_eq!(
        changed.run.stops_claiming(1, at(60)),
        Some(StopsClaiming::StopTime)
    );
    assert_eq!(
        changed.run.stops_claiming(4, at(60)),
        Some(StopsClaiming::LaneRemoved),
        "a removed lane does not stay through the grace period to finish waits"
    );
}

#[test]
fn down_brings_the_stop_time_to_now_and_now_skips_the_grace_and_a_closed_run_stays_closed() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    assert!(matches!(runs.down(None, at(0)), Err(Error::NoOpenRun)));
    let run = runs
        .up(
            &Up {
                lanes: Some(1),
                ..Up::default()
            },
            at(0),
        )
        .unwrap()
        .run;
    assert_eq!(run.until, None);
    let down = runs.down(None, at(30)).unwrap();
    assert_eq!(
        (down.until, down.grace),
        (Some(at(30)), tracker::DEFAULT_GRACE)
    );
    let now = runs.down(Some(jiff::SignedDuration::ZERO), at(31)).unwrap();
    assert_eq!(
        (now.until, now.grace),
        (Some(at(30)), SignedDuration::ZERO),
        "down never moves a stop time later"
    );
    let changed = runs
        .up(
            &Up {
                lanes: Some(2),
                ..Up::default()
            },
            at(32),
        )
        .unwrap()
        .run;
    assert!(
        !runs.close(&now, || at(32)).unwrap(),
        "a run changed since the keeper read it stays open"
    );
    assert_eq!(
        (changed.lanes, changed.until, changed.grace),
        (2, None, tracker::DEFAULT_GRACE),
        "up after down --now takes the down back"
    );
    assert!(runs.close(&changed, || at(32)).unwrap());
    assert!(!runs.close(&changed, || at(33)).unwrap());
    assert_eq!(runs.open_run().unwrap(), None);
    assert_eq!(runs.get(run.id).unwrap().ended_at, Some(at(32)));
    let next = runs
        .up(
            &Up {
                lanes: Some(1),
                ..Up::default()
            },
            at(40),
        )
        .unwrap();
    assert!(next.new);
    assert_ne!(next.run.id, run.id);
}

#[test]
fn a_second_down_with_another_grace_moves_the_end_counted_from_the_first_and_one_without_keeps_it()
{
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let opened = open_with(
        &mut runs,
        Up {
            lanes: Some(2),
            only: Only::Labels(vec![String::from("docs")]),
            ..Up::default()
        },
    );
    let mins = SignedDuration::from_mins;
    for (minute, given, ends) in [
        (30, Some(mins(90)), 120),
        (45, Some(mins(10)), 40),
        (50, Some(mins(60)), 90),
        (55, None, 90),
    ] {
        let foreseen = runs.open_run().unwrap().unwrap().downed(given, at(minute));
        let down = runs.down(given, at(minute)).unwrap();
        assert_eq!(down, foreseen, "down at {minute}");
        assert_eq!(
            (down.until, down.grace_ends()),
            (Some(at(30)), Some(at(ends))),
            "down at {minute}"
        );
        assert_eq!((down.lanes, &down.only), (2, &opened.only));
    }
}

fn open_with(runs: &mut Runs<'_>, up: Up) -> tracker::Run {
    runs.up(&up, at(0)).unwrap().run
}

#[test]
fn up_after_down_clears_the_passed_stop_time_and_keeps_what_down_did_not_touch() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let grace = SignedDuration::from_mins(5);
    open_with(
        &mut runs,
        Up {
            lanes: Some(1),
            until: StopTime::At(at(60)),
            only: Only::Labels(vec![String::from("docs")]),
            grace: Some(grace),
            ..Up::default()
        },
    );
    runs.down(None, at(10)).unwrap();
    let up = runs
        .up(
            &Up {
                lanes: Some(2),
                ..Up::default()
            },
            at(11),
        )
        .unwrap()
        .run;
    assert_eq!(
        (up.lanes, up.until, up.grace, up.only.clone()),
        (2, None, tracker::DEFAULT_GRACE, vec![String::from("docs")]),
        "the stop time down set goes, the grace is the default again and the labels stay"
    );
    assert_eq!(up.stops_claiming(1, at(11)), None);
}

#[test]
fn a_run_keeps_a_stack_lander_only_once_told_and_until_told_otherwise() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let up = |stack_lander| Up {
        lanes: Some(1),
        stack_lander,
        ..Up::default()
    };
    let mut keeps = |told, minute| {
        runs.up(&up(told), at(minute)).unwrap();
        let open = runs.open_run().unwrap().unwrap();
        runs.down(None, at(minute)).unwrap();
        open.stack_lander
    };
    let told = [None, Some(true), None, Some(false), None, Some(true)];
    assert_eq!(
        (0..)
            .zip(told)
            .map(|(n, told)| keeps(told, n))
            .collect::<Vec<_>>(),
        [false, true, true, false, false, true]
    );
    let ended = runs.open_run().unwrap().unwrap();
    assert!(runs.close(&ended, || at(9)).unwrap());
    assert!(!runs.up(&up(None), at(10)).unwrap().run.stack_lander);
}

#[test]
fn up_after_down_now_restores_the_grace_unless_up_gives_one_and_takes_a_new_stop_time() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    open_with(
        &mut runs,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    );
    let down = runs.down(Some(jiff::SignedDuration::ZERO), at(10)).unwrap();
    assert_eq!(down.grace, SignedDuration::ZERO);
    let given = SignedDuration::from_mins(7);
    let up = runs
        .up(
            &Up {
                until: StopTime::At(at(90)),
                grace: Some(given),
                ..Up::default()
            },
            at(11),
        )
        .unwrap()
        .run;
    assert_eq!((up.lanes, up.until, up.grace), (1, Some(at(90)), given));
    runs.down(Some(jiff::SignedDuration::ZERO), at(20)).unwrap();
    let bare = runs.up(&Up::default(), at(21)).unwrap().run;
    assert_eq!(
        (bare.until, bare.grace),
        (None, tracker::DEFAULT_GRACE),
        "a bare up undoes down --now too"
    );
}

#[test]
fn up_before_the_stop_time_keeps_it_and_the_grace_unless_told_and_clears_them_when_told() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let grace = SignedDuration::from_mins(5);
    open_with(
        &mut runs,
        Up {
            lanes: Some(1),
            until: StopTime::At(at(60)),
            only: Only::Labels(vec![String::from("docs")]),
            grace: Some(grace),
            ..Up::default()
        },
    );
    let kept = runs
        .up(
            &Up {
                lanes: Some(3),
                ..Up::default()
            },
            at(10),
        )
        .unwrap()
        .run;
    assert_eq!(
        (kept.until, kept.grace, kept.only.clone()),
        (Some(at(60)), grace, vec![String::from("docs")])
    );
    let cleared = runs
        .up(
            &Up {
                until: StopTime::Clear,
                only: Only::Every,
                ..Up::default()
            },
            at(11),
        )
        .unwrap()
        .run;
    assert_eq!(
        (cleared.lanes, cleared.until, cleared.grace, cleared.only),
        (3, None, grace, Vec::<String>::new())
    );
}

#[test]
fn mine_is_kept_independently_of_the_runs_label_filter() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let start = Up {
        lanes: Some(1),
        only: Only::Labels(vec![String::from("docs")]),
        ..Up::default()
    };
    let first = runs.up(&start, at(0)).unwrap().run;
    assert!(!first.mine);
    let mine = Up {
        mine: Some(true),
        ..Up::default()
    };
    let changed = runs.up(&mine, at(1)).unwrap().run;
    assert!(changed.mine);
    assert_eq!(changed.only, first.only);
    assert_eq!(
        mine.changes(&first, at(1)).unwrap().settings(),
        changed.settings()
    );
    let all_labels = Up {
        only: Only::Every,
        ..Up::default()
    };
    let kept = runs.up(&all_labels, at(2)).unwrap().run;
    assert!(kept.mine);
    assert!(kept.only.is_empty());
    let any = Up {
        mine: Some(false),
        ..Up::default()
    };
    assert_eq!(
        any.grants_needed(&kept, at(3)).unwrap(),
        [tracker::Grantable::WiderRun]
    );
    assert!(!runs.up(&any, at(3)).unwrap().run.mine);
}

#[test]
fn all_is_no_label_name_because_up_only_all_means_every_label() {
    let (_dir, mut store) = store();
    assert!(!tracker::is_label_name(tracker::EVERY_LABEL));
    assert!(tracker::is_probe_name(tracker::EVERY_LABEL));
    assert!(tracker::is_schedule_name(tracker::EVERY_LABEL));
    assert!("+all".parse::<tracker::LabelChange>().is_err());
    assert_eq!(
        "-all".parse::<tracker::LabelChange>(),
        Ok(tracker::LabelChange::Remove(String::from("all"))),
        "a unit labelled all before the name was taken can still lose it"
    );
    let id = Tracker::new(&mut store)
        .add("t", "", "unit", at(0))
        .unwrap();
    store
        .sql()
        .unwrap()
        .execute("INSERT INTO label (unit, name) VALUES (?1, 'all')", [id.0])
        .unwrap();
    let cleaned = Tracker::new(&mut store)
        .label(id, &[tracker::LabelChange::Remove(String::from("all"))])
        .unwrap();
    assert!(cleaned.labels.is_empty(), "{:?}", cleaned.labels);
    assert!(matches!(
        Runs::new(&mut store).up(
            &Up {
                lanes: Some(1),
                only: Only::Labels(vec![String::from("all")]),
                ..Up::default()
            },
            at(0),
        ),
        Err(Error::BadLabelName(_))
    ));
}

#[test]
fn an_attempt_that_does_not_count_leaves_the_unit_queued_on_what_would_be_its_last_attempt() {
    let (_dir, mut store) = store();
    let id = Tracker::new(&mut store)
        .add("t", "", "unit", at(0))
        .unwrap();
    let claim = Tracker::new(&mut store)
        .with_max_attempts(1)
        .claim("lane-1", TTL, at(0))
        .unwrap()
        .unwrap();
    assert!(
        Runs::new(&mut store)
            .do_not_count(id, claim.attempt, "stopped at the stop time", at(1))
            .unwrap()
    );
    assert!(
        !Runs::new(&mut store)
            .do_not_count(id, claim.attempt, "again", at(1))
            .unwrap()
    );
    assert_eq!(
        tracker::counted_attempts(store.sql().unwrap(), id, claim.attempt).unwrap(),
        0
    );
    let unit = Tracker::new(&mut store)
        .with_max_attempts(1)
        .release(id, claim.attempt, "stopped", at(2))
        .unwrap();
    assert_eq!((unit.state, unit.attempt), (State::Queued, 1));
    let again = Tracker::new(&mut store)
        .with_max_attempts(1)
        .claim("lane-1", TTL, at(3))
        .unwrap()
        .unwrap();
    assert_eq!(again.attempt, 2);
    assert_eq!(
        tracker::not_counted(store.sql().unwrap(), id, 2).unwrap(),
        None,
        "only the attempt called off is not counted"
    );
    let unit = Tracker::new(&mut store)
        .with_max_attempts(1)
        .release(id, again.attempt, "failed", at(4))
        .unwrap();
    assert_eq!(unit.state, State::Stuck, "the counted attempt was its last");
}

#[test]
fn a_kind_too_long_for_the_stop_time_is_not_claimed_and_the_wait_says_so() {
    let (_dir, mut store) = store();
    Tracker::new(&mut store)
        .add("long", "", "long", at(0))
        .unwrap();
    let wait = Tracker::new(&mut store)
        .with_too_long(vec![String::from("long")])
        .claim("lane-1", TTL, at(0))
        .unwrap()
        .unwrap_err();
    assert_eq!(wait, Wait::NothingFits { queued: 1 });
    assert!(wait.to_string().contains("stop time"), "{wait}");
    let short = Tracker::new(&mut store)
        .add("short", "", "short", at(0))
        .unwrap();
    let claim = Tracker::new(&mut store)
        .with_too_long(vec![String::from("long")])
        .claim("lane-1", TTL, at(0))
        .unwrap()
        .unwrap();
    assert_eq!(claim.unit.id, short);
}

#[test]
fn the_median_attempt_of_a_kind_counts_only_attempts_that_finished_or_handed_off() {
    let (_dir, mut store) = store();
    assert_eq!(
        tracker::median_finished_attempt(store.sql().unwrap(), "unit").unwrap(),
        None
    );
    for (minutes, finished) in [(10, true), (20, true), (40, true), (600, false)] {
        let id = Tracker::new(&mut store)
            .add("t", "", "unit", at(0))
            .unwrap();
        let claim = Tracker::new(&mut store)
            .claim("lane-1", TTL, at(0))
            .unwrap()
            .unwrap();
        assert_eq!(claim.unit.id, id);
        let mut tracker = Tracker::new(&mut store);
        if finished {
            tracker
                .finish(id, claim.attempt, "done", at(minutes))
                .unwrap();
        } else {
            tracker
                .escalate(id, claim.attempt, "gave up", at(minutes))
                .unwrap();
        }
    }
    assert_eq!(
        tracker::median_finished_attempt(store.sql().unwrap(), "unit").unwrap(),
        Some(SignedDuration::from_mins(20))
    );
    assert_eq!(
        tracker::median_finished_attempt(store.sql().unwrap(), "other").unwrap(),
        None
    );
}

#[test]
fn a_lane_holder_names_its_seat() {
    assert_eq!(tracker::lane_holder(3), "lane-3");
    assert_eq!(tracker::lane_of_holder("lane-3"), Some(3));
    for other in ["lane-0", "lane-03", "lane-", "lane-x", "lander", "a"] {
        assert_eq!(tracker::lane_of_holder(other), None, "{other}");
    }
}

#[test]
fn a_run_moves_to_a_build_once_keeps_its_time_while_on_it_and_up_leaves_its_build_alone() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let first = os::Build::of(b"first");
    let next = os::Build::of(b"next");
    let opened = open_with(
        &mut runs,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    );
    assert_eq!(
        opened.build, None,
        "a new run names no wf build until its keeper writes one"
    );
    assert!(!opened.on_build(&first));
    let moved = runs.move_to_build(&opened, &first, || at(1)).unwrap();
    assert_eq!(
        moved.build,
        Some(tracker::RunBuild {
            build: first.clone(),
            since: at(1),
            schema: Some(store::SCHEMA_VERSION)
        }),
        "the keeper writes the schema its wf build understands beside the build"
    );
    assert!(moved.on_build(&first) && !moved.on_build(&next));
    let again = runs.move_to_build(&moved, &first, || at(2)).unwrap();
    assert_eq!(
        again, moved,
        "the wf build in charge keeps the time it took charge"
    );
    let changed = runs
        .up(
            &Up {
                lanes: Some(2),
                ..Up::default()
            },
            at(3),
        )
        .unwrap()
        .run;
    assert_eq!(
        changed.build, moved.build,
        "up writes no wf build: the keeper does"
    );
    let next_moved = runs.move_to_build(&changed, &next, || at(4)).unwrap();
    assert_eq!(
        next_moved.build,
        Some(tracker::RunBuild {
            build: next,
            since: at(4),
            schema: Some(store::SCHEMA_VERSION)
        })
    );
}

#[test]
fn a_run_keeps_the_time_the_environment_it_passes_on_last_changed_and_its_members_start_since_then()
{
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let (first, next) = ("a".repeat(64), "b".repeat(64));
    let up = Up {
        lanes: Some(1),
        ..Up::default()
    };
    let opened = runs.up(&up, at(0)).unwrap().run;
    assert_eq!(opened.members_start_since(), None);
    assert!(!opened.passes_on(&first));
    let on_build = runs
        .move_to_build(&opened, &os::Build::of(b"first"), || at(1))
        .unwrap();
    let passing = runs.pass_on(&on_build, &first, || at(1)).unwrap();
    assert!(passing.passes_on(&first) && !passing.passes_on(&next));
    let again = runs.pass_on(&passing, &first, || at(2)).unwrap();
    assert_eq!(again, passing, "the same environment is no change");
    let changed = runs.pass_on(&again, &next, || at(3)).unwrap();
    assert_eq!(changed.build, on_build.build);
    assert_eq!(changed.members_start_since(), Some(at(3)));
    let moved = runs
        .move_to_build(&changed, &os::Build::of(b"next"), || at(4))
        .unwrap();
    assert_eq!(moved.environment, changed.environment);
    assert_eq!(moved.members_start_since(), Some(at(4)));
}

#[test]
fn resize_never_reopens_or_overwrites_a_changed_run() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let run = runs
        .up(
            &Up {
                lanes: Some(2),
                until: StopTime::At(at(10)),
                ..Up::default()
            },
            at(0),
        )
        .unwrap()
        .run;
    let changed = runs.resize(run.id, 2, 1, at(1)).unwrap();
    assert_eq!(
        changed,
        tracker::Run {
            lanes: 1,
            ..run.clone()
        }
    );
    assert!(runs.resize(run.id, 2, 3, at(2)).is_err());
    assert!(runs.resize(run.id, 1, 3, at(10)).is_err());
    assert!(runs.resize(tracker::RunId(33), 1, 3, at(1)).is_err());
    assert_eq!(runs.get(run.id).unwrap(), changed);
}

#[test]
fn a_seat_waits_twice_as_long_each_time_and_ten_minutes_again_once_it_outlives_a_try_or_up_runs() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let lanes = Up {
        lanes: Some(1),
        ..Up::default()
    };
    let id = runs.up(&lanes, at(0)).unwrap().run.id;
    let mut minute = 0;
    let mut left_down_for = |runs: &mut Runs<'_>| {
        minute += 1;
        runs.leave_down(id, 1, "died twice", || at(minute)).unwrap();
        let next = runs.get(id).unwrap().next_try(1, at(minute)).unwrap();
        next.duration_since(at(minute)).as_mins()
    };
    let try_again = |runs: &mut Runs<'_>| {
        assert!(runs.try_again(id, 1, at(500)).unwrap());
        let run = runs.get(id).unwrap();
        assert!(run.left_down.is_empty() && run.retrying.contains_key(&1));
    };
    for minutes in [10, 20, 40, 80, 120, 120] {
        assert_eq!(left_down_for(&mut runs), minutes);
        try_again(&mut runs);
    }
    assert!(runs.outlived_its_retry(id, 1, at(520)).unwrap());
    assert_eq!(left_down_for(&mut runs), 10);
    try_again(&mut runs);
    runs.up(&Up::default(), at(530)).unwrap();
    assert!(
        !runs.outlived_its_retry(id, 1, at(531)).unwrap(),
        "up came first"
    );
    assert_eq!(left_down_for(&mut runs), 10);
    runs.up(&Up::default(), at(540)).unwrap();
    assert!(!runs.try_again(id, 1, at(541)).unwrap(), "up came first");
    assert!(runs.get(id).unwrap().retrying.is_empty());
}

#[test]
fn a_seat_left_down_until_up_is_never_tried_again_and_no_try_is_told_past_the_stop_time() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let stops = Up {
        lanes: Some(2),
        until: StopTime::At(at(12)),
        ..Up::default()
    };
    let id = runs.up(&stops, at(0)).unwrap().run.id;
    runs.leave_down_until_up(id, 1, "its file is unread", || at(1))
        .unwrap();
    runs.leave_down(id, 2, "died twice", || at(1)).unwrap();
    let run = runs.get(id).unwrap();
    assert_eq!(run.next_try(1, at(2)), None);
    assert!(!runs.try_again(id, 1, at(500)).unwrap());
    assert_eq!(run.next_try(2, at(2)), Some(at(11)));
    assert_eq!(run.next_try(2, at(12)), None);
    runs.up(&Up::default(), at(3)).unwrap();
    runs.leave_down(id, 2, "died twice", || at(3)).unwrap();
    assert_eq!(
        runs.get(id).unwrap().next_try(2, at(4)),
        None,
        "the run stops a minute before its pause ends"
    );
}

#[test]
fn up_after_a_wait_leaves_alone_a_run_that_stopped_since_the_last_look() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let lanes = Up {
        lanes: Some(1),
        ..Up::default()
    };
    let run = runs.up(&lanes, at(0)).unwrap().run;
    let mut waited = Waited::default();
    waited.saw(Some(&run), at(1));
    let clears = Up {
        until: StopTime::Clear,
        ..lanes.clone()
    };
    assert!(
        !runs.up_after_a_wait(&clears, waited, || at(2)).unwrap().new,
        "a run still claiming is changed"
    );
    let down = runs.down(None, at(3)).unwrap();
    for up in [&lanes, &clears] {
        assert!(matches!(
            runs.up_after_a_wait(up, waited, || at(3)),
            Err(Error::RunStoppedInTheWait(id)) if id == run.id
        ));
        assert_eq!(runs.open_run().unwrap().as_ref(), Some(&down));
    }
    assert!(runs.close(&down, || at(4)).unwrap());
    assert!(matches!(
        runs.up_after_a_wait(&lanes, waited, || at(5)),
        Err(Error::RunStoppedInTheWait(_))
    ));
    let ends = Up {
        until: StopTime::At(at(6)),
        ..lanes.clone()
    };
    assert!(matches!(
        runs.up_after_a_wait(&ends, Waited::default(), || at(6)),
        Err(Error::StopTimePassedInTheWait(until)) if until == at(6)
    ));
    assert_eq!(runs.open_run().unwrap(), None);
    assert!(
        runs.up_after_a_wait(&lanes, Waited::default(), || at(7))
            .unwrap()
            .new,
        "with no run open when it was asked, up opens one"
    );
}

#[test]
fn a_claim_of_one_kind_waits_for_that_kind_and_not_for_other_queued_work() {
    let (_dir, mut store) = store();
    let quick_claimed = |store: &mut Store, too_long: &[&str], labels: LabelFilter| {
        Tracker::new(store)
            .with_only_kinds(Some(&[String::from("quick")]))
            .with_too_long(too_long.iter().map(|&kind| kind.to_owned()).collect())
            .with_labels(labels)
            .claim("lane-1", TTL, at(1))
            .unwrap()
            .map(|claim| claim.unit.id)
    };
    let every = LabelFilter::default;
    Tracker::new(&mut store)
        .add("long", "", "long", at(0))
        .unwrap();
    for too_long in [&[][..], &["long"]] {
        assert_eq!(
            quick_claimed(&mut store, too_long, every()),
            Err(Wait::Empty)
        );
    }
    let quick = Tracker::new(&mut store)
        .add("quick", "", "quick", at(0))
        .unwrap();
    assert_eq!(
        quick_claimed(&mut store, &["long", "quick"], every()),
        Err(Wait::NothingFits { queued: 1 })
    );
    assert_eq!(
        quick_claimed(&mut store, &[], LabelFilter::only(["mine"])),
        Err(Wait::OnlyOtherLabels { queued: 1 })
    );
    assert_eq!(quick_claimed(&mut store, &[], every()), Ok(quick));
}

#[test]
fn a_run_keeps_its_hours_across_up_and_down_until_they_are_changed_or_dropped() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let night: tracker::Hours = "22:00-08:00".parse().unwrap();
    let evening: tracker::Hours = "18:00-23:30".parse().unwrap();
    let up = |hours| Up {
        lanes: Some(1),
        hours,
        ..Up::default()
    };
    let mut minute = 0;
    let mut hours_after = |asked| {
        minute += 2;
        let opened = runs.up(&up(asked), at(minute)).unwrap().run.hours;
        let kept = runs.down(None, at(minute + 1)).unwrap().hours;
        assert_eq!(opened, kept, "down leaves them");
        opened
    };
    assert_eq!(hours_after(ClaimHours::Keep), None);
    assert_eq!(hours_after(ClaimHours::Within(night)), Some(night));
    assert_eq!(hours_after(ClaimHours::Keep), Some(night));
    assert_eq!(hours_after(ClaimHours::Within(evening)), Some(evening));
    assert_eq!(hours_after(ClaimHours::AllDay), None);
}

#[test]
fn a_run_keeps_its_queue_cap_until_it_is_changed_or_dropped_and_the_next_run_has_none() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let first = Up {
        lanes: Some(2),
        until: StopTime::At(at(5000)),
        only: Only::Labels(vec![String::from("docs")]),
        ..Up::default()
    };
    let opened = runs.up(&first, at(0)).unwrap().run;
    assert_eq!(QueueCap::of(Some(&opened), 10), QueueCap::Factorys(10));
    let mut with = |queue_cap, second| {
        let up = Up {
            queue_cap,
            ..Up::default()
        };
        runs.up(&up, at(second)).unwrap().run
    };
    let fourteen = 14.try_into().unwrap();
    let raised = with(NewQueueCap::Runs(fourteen), 1);
    assert_eq!(QueueCap::of(Some(&raised), 10), QueueCap::Runs(fourteen));
    let only_the_cap_changed = tracker::Run {
        queue_cap: Some(fourteen),
        upped_at: at(1),
        ..opened
    };
    assert_eq!(raised, only_the_cap_changed);
    assert_eq!(with(NewQueueCap::Keep, 2).queue_cap, Some(fourteen));
    assert_eq!(with(NewQueueCap::Factorys, 3).queue_cap, None);
    with(NewQueueCap::Runs(fourteen), 4);
    let ended = runs.down(None, at(5)).unwrap();
    assert_eq!(ended.queue_cap, Some(fourteen));
    assert!(runs.close(&ended, || at(6)).unwrap());
    let next = runs.up(&first, at(7)).unwrap().run;
    assert_eq!(QueueCap::of(Some(&next), 10), QueueCap::Factorys(10));
}

#[test]
fn an_up_while_a_lane_restarts_leaves_the_restart_to_be_done() {
    let (_dir, mut store) = store();
    let mut runs = Runs::new(&mut store);
    let lanes = Up {
        lanes: Some(2),
        ..Up::default()
    };
    let id = runs.up(&lanes, at(0)).unwrap().run.id;
    let lane = BTreeMap::from([(1, String::from("lane-1"))]);
    let asked = runs.restart(id, &lane, at(1)).unwrap();
    runs.up(&Up::default(), at(2)).unwrap();
    let run = runs.get(id).unwrap();
    assert_eq!(run.asked_to_restart(1).unwrap().asked_at, at(1));
    assert!(run.asked_to_restart(2).is_none());
    assert!(runs.starts_after_a_restart(id, 1, at(3)).unwrap());
    runs.up(&Up::default(), at(4)).unwrap();
    assert!(!runs.looked_since(&asked, 1).unwrap());
    assert!(runs.ran_its_first_look(id, 1, "lane-1", || at(5)).unwrap());
    assert!(runs.looked_since(&asked, 1).unwrap());
    assert!(
        !runs.ran_its_first_look(id, 1, "lane-1", || at(6)).unwrap(),
        "only the first look is recorded"
    );
    assert!(
        !runs.ran_its_first_look(id, 2, "lane-2", || at(6)).unwrap(),
        "a lane nobody restarted records none"
    );
    let again = runs.restart(id, &lane, at(7)).unwrap();
    assert!(
        !runs.looked_since(&again, 1).unwrap(),
        "a look before a restart does not answer it"
    );
}
