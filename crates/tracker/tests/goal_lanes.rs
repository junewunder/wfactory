#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::Timestamp;
use machines::goal_lane::State;
use store::Store;
use tracker::{
    Acting, Error, GoalLane, NewGoal, NewGoalLane, Only, RunId, Runs, StopTime, StopsClaiming, Up,
};

const TRIM: NewGoalLane<'_> = NewGoalLane {
    name: "trim-tests",
    label: "slow",
    kind: None,
    goal: "tests under 1475 seconds",
    reading: Some(1912.0),
};

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_700_000_000 + second).unwrap()
}

fn by(name: &str, why: &str) -> Acting {
    Acting::new(name, why).unwrap()
}

fn opened() -> (tempfile::TempDir, Store, RunId) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("state.db"), uuid::Uuid::nil()).unwrap();
    let up = Up {
        lanes: Some(2),
        until: StopTime::At(at(1000)),
        only: Only::Labels(vec![String::from("docs")]),
        ..Up::default()
    };
    let run = Runs::new(&mut store).up(&up, at(0)).unwrap().run.id;
    (dir, store, run)
}

fn start(store: &mut Store, second: i64) -> GoalLane {
    Runs::new(store)
        .acting(&by("overseer-1", "every landing waits on them"))
        .start_goal_lane(&TRIM, at(second))
        .unwrap()
}

fn goal(text: &str, same_number: bool, reading: Option<f64>) -> NewGoal<'_> {
    NewGoal {
        text,
        same_number,
        reading,
    }
}

fn values(lane: &GoalLane) -> (Option<f64>, Option<f64>) {
    let value = |reading: &Option<tracker::Reading>| reading.as_ref().map(|read| read.value);
    (value(&lane.first_reading), value(&lane.latest_reading))
}

#[test]
fn a_replaced_goal_leaves_the_lane_working_and_the_log_keeps_both_with_who_and_why() {
    let (_dir, mut store, _) = opened();
    let lane = start(&mut store, 1);
    let better = "no test over 10 seconds";
    let changed = Runs::new(&mut store)
        .acting(&by("worker-7", "three tests are half the time"))
        .set_lane_goal("trim-tests", &goal(better, false, None), at(2))
        .unwrap();
    assert_eq!((changed.seat, changed.state), (lane.seat, State::Working));
    assert_eq!(changed.goal.text, better);
    assert_eq!(changed.started_by, "overseer-1");
    let id = i64::from(lane.seat - tracker::GOAL_SEATS_FROM);
    let kept: Vec<_> = store
        .transitions("goal_lane", id)
        .unwrap()
        .into_iter()
        .map(|moved| (moved.actor, moved.note, moved.detail["goal"].clone()))
        .collect();
    let said = |who: &str, why: &str, goal: &str| (who.into(), why.into(), goal.into());
    assert_eq!(
        kept,
        [
            said("overseer-1", "every landing waits on them", TRIM.goal),
            said("worker-7", "three tests are half the time", better),
        ]
    );
}

#[test]
fn readings_start_again_with_a_new_goal_unless_it_is_about_the_same_number() {
    let (_dir, mut store, _) = opened();
    assert_eq!(values(&start(&mut store, 1)), (Some(1912.0), Some(1912.0)));
    let acting = by("worker-7", "measured");
    let mut runs = Runs::new(&mut store).acting(&acting);
    let read = runs.read_lane_goal("trim-tests", 1475.0, at(2)).unwrap();
    assert_eq!(values(&read), (Some(1912.0), Some(1475.0)));
    let lower = goal("tests under 1000 seconds", true, None);
    let lower = runs.set_lane_goal("trim-tests", &lower, at(3)).unwrap();
    assert_eq!(values(&lower), (Some(1912.0), Some(1475.0)));
    let other = goal("no test over 10 seconds", false, Some(41.0));
    let other = runs.set_lane_goal("trim-tests", &other, at(4)).unwrap();
    assert_eq!(values(&other), (Some(41.0), Some(41.0)));
}

#[test]
fn a_goal_lane_takes_its_label_alone_until_it_is_ended_or_the_run_stops() {
    let (_dir, mut store, run) = opened();
    let seat = start(&mut store, 1).seat;
    let mut runs = Runs::new(&mut store);
    let open = runs.get(run).unwrap();
    assert_eq!(open.labels_of(seat).to_string(), "+slow");
    assert_eq!(open.labels_of(1).to_string(), "+docs");
    assert_eq!(open.wanted_lanes().collect::<Vec<_>>(), [1, 2, seat]);
    assert_eq!(open.stops_claiming(seat, at(2)), None);
    assert_eq!(
        open.stops_claiming(seat, at(1000)),
        Some(StopsClaiming::StopTime)
    );
    let ending = runs.end_goal_lane("trim-tests", at(3)).unwrap();
    assert_eq!(ending.state, State::Ending);
    let open = runs.get(run).unwrap();
    assert_eq!(
        open.stops_claiming(seat, at(4)),
        Some(StopsClaiming::GoalLaneEnded)
    );
    assert_eq!(open.stops_claiming(1, at(4)), None);
    assert!(runs.goal_lane_gone(run, seat, at(5)).unwrap());
    assert!(!runs.goal_lane_gone(run, seat, at(6)).unwrap());
    assert!(runs.get(run).unwrap().goal_lanes.is_empty());
    let again = start(&mut store, 7);
    assert_ne!(again.seat, seat, "a name may come back, a seat never");
}

#[test]
fn mine_still_checks_a_working_goal_lane_with_zero_regular_lanes() {
    let (_dir, mut store, _) = opened();
    start(&mut store, 1);
    let mut runs = Runs::new(&mut store);
    let up = Up {
        lanes: Some(0),
        mine: Some(true),
        lane_kinds: Some(tracker::LaneKinds {
            first: String::from("custom"),
            with_issue_queue: [String::from("issues")].into(),
        }),
        ..Up::default()
    };
    assert!(matches!(
        runs.up(&up, at(2)),
        Err(Error::MineNeedsIssueLane)
    ));
    runs.end_goal_lane(TRIM.name, at(3)).unwrap();
    assert!(runs.up(&up, at(4)).unwrap().run.mine);
}

#[test]
fn a_goal_lane_ends_with_its_run_and_the_next_run_has_none() {
    let (_dir, mut store, run) = opened();
    start(&mut store, 1);
    let mut runs = Runs::new(&mut store);
    runs.down(Some(jiff::SignedDuration::ZERO), at(2)).unwrap();
    let open = runs.get(run).unwrap();
    assert!(runs.close(&open, || at(3)).unwrap());
    assert_eq!(runs.goal_lanes(run).unwrap()[0].state, State::Ended);
    let up = Up {
        lanes: Some(1),
        ..Up::default()
    };
    let next = runs.up(&up, at(4)).unwrap().run;
    assert!(next.goal_lanes.is_empty());
    assert!(matches!(
        runs.end_goal_lane("trim-tests", at(5)),
        Err(Error::NoSuchGoalLane { .. })
    ));
}

#[test]
fn what_would_leave_a_lane_unnamed_unexplained_or_idle_is_refused_and_changes_nothing() {
    let (_dir, mut store, run) = opened();
    let why = by("overseer-1", "slow");
    let refused = |store: &mut Store, new: NewGoalLane<'_>, acting: &Acting, second| {
        Runs::new(store)
            .acting(acting)
            .start_goal_lane(&new, at(second))
            .unwrap_err()
            .to_string()
    };
    let named = |name| NewGoalLane { name, ..TRIM };
    let aimed = |goal| NewGoalLane { goal, ..TRIM };
    for (new, acting, second, says) in [
        (named("Trim tests"), &why, 1, "trim-tests"),
        (aimed("  "), &why, 1, "one line"),
        (aimed("faster\nand smaller"), &why, 1, "one line"),
        (TRIM, &Acting::default(), 1, "--note"),
        (TRIM, &why, 1000, "stop time"),
    ] {
        let said = refused(&mut store, new, acting, second);
        assert!(said.contains(says), "{says:?} in {said:?}");
    }
    assert!(Runs::new(&mut store).goal_lanes(run).unwrap().is_empty());
    start(&mut store, 2);
    let twice = refused(&mut store, TRIM, &why, 3);
    assert!(twice.contains("goal-lane goal trim-tests"), "{twice}");
}

#[test]
fn news_names_a_goal_lane_left_down_by_its_name() {
    let (_dir, mut store, run) = opened();
    let seat = start(&mut store, 1).seat;
    Runs::new(&mut store)
        .leave_down(run, seat, "it died twice", || at(2))
        .unwrap();
    let news = tracker::news(
        store.sql().unwrap(),
        tracker::Cursor::START,
        at(60),
        "usage limit",
    )
    .unwrap();
    let says: Vec<&str> = news.items.iter().map(|item| item.says.as_str()).collect();
    assert!(
        says.contains(&format!("trim-tests (lane-{seat}) is left down: it died twice").as_str()),
        "{says:?}"
    );
}
