#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::SignedDuration;
use jobs::Request;
use lane::{Clock, Cx, Keeper, Kept, Member, Mode, Outcome, Programs, Restarts, Returned, Stop};
use machines::Machine;
use machines::unit::State;
use os::{How, Observed, Os};
use support::{Harness, SessionPlan, ask, ended, exited, outcome_of};
use test_services::AnotherLooksFirst;
use tracker::{Run, RunId, Runs, StopTime, Tracker, Unit, Up};

const LANE: &str = "lane-1";

fn writes_and_lands(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let long = lane::Ask {
        time_limit: SignedDuration::from_hours(5),
        silent_after: Some(SignedDuration::from_hours(5)),
        ..ask(&unit.body)
    };
    match outcome_of(cx.session(&workspace, &long)?) {
        Ok(outcome) => Ok(outcome),
        Err(said) => Ok(Outcome::finished(format!("{said:?}"))),
    }
}

fn open_run(harness: &Harness, up: Up) -> Run {
    Runs::new(&mut harness.store())
        .up(&up, harness.clock.now())
        .unwrap()
        .run
}

fn add(harness: &Harness, kind: &str) -> tracker::UnitId {
    Tracker::new(&mut harness.store())
        .add("write a draft", "Write a draft.", kind, harness.clock.now())
        .unwrap()
}

fn lane_setup<'a>(
    harness: &'a Harness,
    store: &'a mut store::Store,
    run: RunId,
) -> lane::Setup<'a> {
    let mut setup = harness.setup(store, &harness.worker);
    setup.settings.holder = String::from(LANE);
    setup.settings.run = Some(run);
    setup.settings.max_attempts = 1;
    setup
}

fn launch_for(harness: &Harness) -> impl Fn(Member, &Run) -> Request + use<> {
    let (dir, output_dir) = (harness.root.clone(), harness.state_dir.join(lane::JOBS_DIR));
    move |member, _run| Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("member"), member.to_string()],
        dir: dir.clone(),
        env: Default::default(),
        output_dir: output_dir.clone(),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(1),
        time_limit: None,
        tag: None,
    }
}

fn members_run(harness: &Harness) {
    for member in [
        "member lane-1",
        "member lane-2",
        "member lane-3",
        "member lander",
        "member stack-lander",
    ] {
        harness.check_ends(
            member,
            vec![Observed::Running {
                pid: 7,
                memory_in_use: None,
            }],
        );
    }
}

fn keep_once(harness: &Harness, on_down: &mut dyn FnMut() -> Result<(), String>) -> Kept {
    keep_once_through(harness, &*harness.os, on_down)
}

fn keep_once_through(
    harness: &Harness,
    os: &dyn Os,
    on_down: &mut dyn FnMut() -> Result<(), String>,
) -> Kept {
    let mut store = harness.store();
    let launch = launch_for(harness);
    Keeper::new(
        &mut store,
        os,
        &*harness.clock,
        &launch,
        support::first_build(),
        &support::installed_first_build,
    )
    .keep(on_down)
    .unwrap()
}

fn keep_on(harness: &Harness, build: &os::Build, installed: &os::Build) -> Kept {
    let mut store = harness.store();
    let launch = launch_for(harness);
    let installed = installed.clone();
    let file_build = move |_: &std::path::Path| Ok(installed.clone());
    Keeper::new(
        &mut store,
        &*harness.os,
        &*harness.clock,
        &launch,
        build.clone(),
        &file_build,
    )
    .keep(&mut || Ok(()))
    .unwrap()
}

fn keep_passing_on(harness: &Harness, environment: &str) -> Kept {
    let mut store = harness.store();
    let launch = launch_for(harness);
    Keeper::new(
        &mut store,
        &*harness.os,
        &*harness.clock,
        &launch,
        support::first_build(),
        &support::installed_first_build,
    )
    .passing_on(Some(environment.repeat(64)))
    .keep(&mut || Ok(()))
    .unwrap()
}

fn keep_with_file_unread(harness: &Harness) -> Kept {
    let mut store = harness.store();
    let launch = launch_for(harness);
    let unread = |file: &std::path::Path| {
        Err(os::BuildUnread {
            path: file.to_path_buf(),
            why: String::from("No such file or directory (os error 2)"),
        })
    };
    Keeper::new(
        &mut store,
        &*harness.os,
        &*harness.clock,
        &launch,
        support::first_build(),
        &unread,
    )
    .keep(&mut || Ok(()))
    .unwrap()
}

fn member_jobs(harness: &Harness, member: &str) -> Vec<jobs::Job> {
    let mut store = harness.store();
    jobs::Jobs::new(&mut store, &*harness.os)
        .list(None)
        .unwrap()
        .into_iter()
        .filter(|job| job.spec.command.join(" ") == format!("member {member}"))
        .collect()
}

#[test]
fn a_lane_is_not_given_a_unit_it_is_not_expected_to_finish_before_the_stop_time() {
    let harness = Harness::new();
    let unit = add(&harness, "unit");
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            until: StopTime::At(harness.clock.now() + SignedDuration::from_mins(30)),
            ..Up::default()
        },
    );
    let programs = Programs::new().with("unit", writes_and_lands);
    let mut store = harness.store();
    let settled = lane::work(
        &mut lane_setup(&harness, &mut store, run.id),
        &programs,
        Mode::UntilEmpty,
    )
    .unwrap();
    assert!(settled.is_empty(), "{settled:?}");
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(
        (found.state, found.attempt),
        (State::Queued, 0),
        "45 minutes, the length of a kind with no finished attempts, does not fit in 30"
    );
    harness.plan(SessionPlan::says(lane::Submitted::Done, "drafted"));
    let mut store = harness.store();
    let mut setup = lane_setup(&harness, &mut store, run.id);
    setup
        .settings
        .expects
        .insert(String::from("unit"), SignedDuration::from_mins(20));
    let settled = lane::work(&mut setup, &programs, Mode::UntilEmpty).unwrap();
    assert_eq!(
        settled.len(),
        1,
        "a kind the factory expects to take 20 minutes fits"
    );
    assert_eq!(settled[0].unit, unit);
}

fn gives_up_once_its_session_ends(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let long = lane::Ask {
        time_limit: SignedDuration::from_hours(5),
        silent_after: Some(SignedDuration::from_hours(5)),
        ..ask(&unit.body)
    };
    let said = cx.session(&workspace, &long)?;
    Ok(Outcome::Cant {
        why: format!("the session ended with {said:?}"),
    })
}

#[test]
fn at_the_stop_time_plus_grace_the_keeper_stops_the_session_keeps_its_work_and_the_attempt_does_not_count()
 {
    stopped_at_grace_end(writes_and_lands);
}

#[test]
fn a_program_that_gives_up_after_its_session_was_stopped_at_the_stop_time_hands_the_unit_back() {
    stopped_at_grace_end(gives_up_once_its_session_ends);
}

fn stopped_at_grace_end(program: lane::Program) {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    members_run(&harness);
    let unit = add(&harness, "unit");
    let start = harness.clock.now();
    let until = start + SignedDuration::from_hours(1);
    let grace = SignedDuration::from_mins(20);
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            until: StopTime::At(until),
            grace: Some(grace),
            ..Up::default()
        },
    );
    harness.plan(SessionPlan {
        writes: vec![(String::from("draft.txt"), String::from("half a draft"))],
        ..SessionPlan::ends(vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }])
    });
    let kept = Arc::new(Mutex::new(Vec::new()));
    let (seen, db, clock, os) = (
        kept.clone(),
        harness.db.clone(),
        harness.clock.clone(),
        harness.os.clone(),
    );
    let launch = launch_for(&harness);
    harness.clock.on_sleep(move |now| {
        let mut store = store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        let mut keeper = Keeper::new(
            &mut store,
            &*os,
            &*clock,
            &launch,
            support::first_build(),
            &support::installed_first_build,
        );
        let result = keeper.keep(&mut || Ok(())).unwrap();
        seen.lock().unwrap().push((now, result));
        if now < until + grace {
            clock.advance(SignedDuration::from_mins(5));
        }
    });
    let mut store = harness.store();
    let settled = lane::work(
        &mut lane_setup(&harness, &mut store, run.id),
        &Programs::new().with("unit", program),
        Mode::UntilEmpty,
    )
    .unwrap();
    harness.clock.clear_on_sleep();
    assert_eq!(settled.len(), 1, "{settled:?}");
    let settled_at = harness.clock.now();
    assert!(
        settled_at >= until + grace && settled_at < until + grace + SignedDuration::from_mins(6),
        "stopped at {settled_at}, the grace ran out at {}",
        until + grace
    );
    let (found, transitions) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(
        transitions
            .iter()
            .find(|t| t.event == machines::unit::Event::Release)
            .unwrap()
            .cause,
        tracker::Cause::StopTime
    );
    assert_eq!(
        (found.state, found.attempt),
        (State::Queued, 1),
        "on its last attempt, a counted one would be stuck"
    );
    let store = harness.store();
    assert_eq!(
        tracker::not_counted(store.sql().unwrap(), unit, 1)
            .unwrap()
            .as_deref(),
        Some(lane::STOPPED_AT_STOP_TIME)
    );
    assert_eq!(
        tracker::counted_attempts(store.sql().unwrap(), unit, 1).unwrap(),
        0
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:draft.txt", harness.branch(1))]
        ),
        "half a draft",
        "the stopped session's work is on the unit's branch"
    );
    assert!(
        kept.lock()
            .unwrap()
            .iter()
            .all(|(_, kept)| *kept == Kept::Keeping(run.id)),
        "the lane still held its claim, so the run stayed open"
    );
}

fn finishes_once_its_session_ends(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match gives_up_once_its_session_ends(cx, unit)? {
        Outcome::Cant { why } => Ok(Outcome::finished(why)),
        other => Ok(other),
    }
}

fn is_up(harness: &Harness, member: &str) -> bool {
    let job = member_jobs(harness, member).pop().unwrap();
    !job.state.is_final() && job.state != machines::job::State::Stopping
}

fn down(harness: &Harness, grace: Option<SignedDuration>) -> Run {
    Runs::new(&mut harness.store())
        .down(grace, harness.clock.now())
        .unwrap()
}

fn at_down(harness: &Harness, run: &Run) -> Vec<(tracker::UnitId, lane::AtDown)> {
    lane::units_at_down(&mut harness.store(), None, run, harness.clock.now())
        .unwrap()
        .into_iter()
        .map(|unit| (unit.unit, unit.at_down))
        .collect()
}

fn sessions_run_on(harness: &Harness) {
    harness.plan(SessionPlan::ends(vec![Observed::Running {
        pid: 9,
        memory_in_use: None,
    }]));
}

fn work_while_kept(
    harness: &Harness,
    (run, program): (RunId, lane::Program),
    each_time: impl Fn() + Send + Sync + 'static,
) -> Vec<lane::Settled> {
    harness.clock.on_sleep(move |_| each_time());
    let mut store = harness.store();
    let settled = lane::work(
        &mut lane_setup(harness, &mut store, run),
        &Programs::new().with("unit", program),
        Mode::UntilEmpty,
    )
    .unwrap();
    harness.clock.clear_on_sleep();
    settled
}

#[test]
fn down_with_a_longer_grace_leaves_a_session_of_80_minutes_running_to_its_end() {
    let harness = Arc::new(Harness::new());
    harness.os.on_stop(|_| Some(Observed::Absent));
    members_run(&harness);
    let unit = add(&harness, "unit");
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    );
    assert_eq!(run.grace, tracker::DEFAULT_GRACE);
    sessions_run_on(&harness);
    let began = harness.clock.now();
    let kept = harness.clone();
    let settled = work_while_kept(
        &harness,
        (run.id, finishes_once_its_session_ends),
        move || {
            let ran = kept.clock.now().duration_since(began);
            if Runs::new(&mut kept.store())
                .get(run.id)
                .unwrap()
                .until
                .is_none()
            {
                down(&kept, Some(SignedDuration::from_mins(90)));
            }
            keep_once(&kept, &mut || Ok(()));
            if ran < SignedDuration::from_mins(80) {
                kept.clock.advance(SignedDuration::from_mins(5));
            } else {
                let sessions =
                    lane::sessions_in_flight(&mut kept.store(), &*kept.os, kept.clock.now())
                        .unwrap();
                for session in sessions {
                    kept.os.set(&session.job.name, exited(0));
                }
            }
        },
    );
    assert_eq!(settled.len(), 1, "{settled:?}");
    let ended = harness.clock.now().duration_since(began);
    assert!(ended >= SignedDuration::from_mins(80), "{ended:#}");
    let (found, moves) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!((found.state, found.attempt), (State::Done, 1), "{moves:?}");
    assert_eq!(
        tracker::not_counted(harness.store().sql().unwrap(), unit, 1).unwrap(),
        None
    );
}

#[test]
fn what_down_says_of_each_unit_in_flight_is_what_then_happens_to_it() {
    for grace in [
        None,
        Some(SignedDuration::from_mins(90)),
        Some(SignedDuration::ZERO),
    ] {
        down_does_what_it_says(grace);
    }
}

fn down_does_what_it_says(grace: Option<SignedDuration>) {
    let harness = Arc::new(Harness::new());
    harness.os.on_stop(|_| Some(Observed::Absent));
    members_run(&harness);
    let began = harness.clock.now();
    let day = SignedDuration::from_hours(24);
    let claim = |holder: &str| {
        let unit = add(&harness, "unit");
        let mut store = harness.store();
        let claim = Tracker::new(&mut store).claim(holder, day, began);
        assert_eq!(claim.unwrap().unwrap().unit.id, unit);
        unit
    };
    let landing = claim("lane-9");
    let hand_off = tracker::HandOff {
        commit: String::from("c1"),
        base: String::from("t0"),
        checked: serde_json::json!({"commit": "c1", "checks": []}),
        checks: serde_json::json!([]),
        scope: None,
    };
    Tracker::new(&mut harness.store())
        .hand_off(landing, 1, &hand_off, began)
        .unwrap();
    let owners = claim("claude-session-1");
    let worked = add(&harness, "unit");
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    );
    sessions_run_on(&harness);
    let said = Arc::new(Mutex::new(None));
    let (kept, says) = (harness.clone(), said.clone());
    let id = run.id;
    let settled = work_while_kept(&harness, (id, writes_and_lands), move || {
        let mut says = says.lock().unwrap();
        if says.is_none() {
            keep_once(&kept, &mut || Ok(()));
            let run = Runs::new(&mut kept.store()).get(id).unwrap();
            let before = at_down(&kept, &run.downed(grace, kept.clock.now()));
            assert_eq!(Runs::new(&mut kept.store()).get(id).unwrap(), run);
            let downed = down(&kept, grace);
            assert_eq!(at_down(&kept, &downed), before);
            *says = Some((before, downed.grace_ends().unwrap()));
        }
        let (_, ends) = says.as_ref().unwrap();
        if kept.clock.now() < *ends {
            assert!(is_up(&kept, "lander"));
            kept.clock.advance(SignedDuration::from_mins(1));
        }
        keep_once(&kept, &mut || Ok(()));
    });
    let (listed, ends) = said.lock().unwrap().take().unwrap();
    let session_since = {
        let mut store = harness.store();
        let jobs = jobs::Jobs::new(&mut store, &*harness.os)
            .list(None)
            .unwrap();
        let tag = format!("t{worked}.a1.");
        let of_unit = |job: &&jobs::Job| job.tag.as_deref().is_some_and(|t| t.starts_with(&tag));
        let session = jobs.iter().rfind(of_unit).unwrap();
        let stopped = session.ended_at.unwrap();
        assert!(
            stopped >= ends && stopped < ends + SignedDuration::from_mins(3),
            "{grace:?}: said {ends}, stopped at {stopped}"
        );
        session.launched_at
    };
    let lands = if grace == Some(SignedDuration::ZERO) {
        lane::AtDown::LandingLeft { lander_down: None }
    } else {
        lane::AtDown::LandsUntil { until: ends }
    };
    assert_eq!(
        listed,
        [
            (landing, lands),
            (owners, lane::AtDown::NotOfTheRun),
            (
                worked,
                lane::AtDown::SessionStops {
                    session_since,
                    stops_at: ends
                }
            ),
        ],
        "{grace:?}"
    );
    assert_eq!(settled.len(), 1, "{settled:?}");
    keep_once(&harness, &mut || Ok(()));
    assert!(!is_up(&harness, "lander"), "{grace:?}");
    let state = |unit| {
        Tracker::new(&mut harness.store())
            .show(unit)
            .unwrap()
            .0
            .state
    };
    assert_eq!(
        [landing, owners, worked].map(state),
        [State::ReadyToLand, State::Claimed, State::Queued],
        "{grace:?}"
    );
}

fn waits_for_the_time_in_its_body(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let ends_at: jiff::Timestamp = unit.body.parse().unwrap();
    cx.wait_on(lane::Wait::on([tracker::On::Time(ends_at)]))?;
    Ok(Outcome::finished("merged"))
}

struct WaitedAtTheStopTime {
    harness: Harness,
    run: Run,
    waited: tracker::UnitId,
    queued: tracker::UnitId,
    until: jiff::Timestamp,
    wait_ends: jiff::Timestamp,
}

const GRACE: SignedDuration = SignedDuration::from_mins(20);

impl WaitedAtTheStopTime {
    fn new(wait_ends_after_the_stop_time: SignedDuration) -> WaitedAtTheStopTime {
        let harness = Harness::new();
        harness.os.on_stop(|_| Some(Observed::Absent));
        members_run(&harness);
        let start = harness.clock.now();
        let until = start + SignedDuration::from_hours(1);
        let wait_ends = until + wait_ends_after_the_stop_time;
        let run = open_run(
            &harness,
            Up {
                lanes: Some(2),
                until: StopTime::At(until),
                grace: Some(GRACE),
                ..Up::default()
            },
        );
        let waited = Tracker::new(&mut harness.store())
            .add("merge the draft", &wait_ends.to_string(), "unit", start)
            .unwrap();
        let mut store = harness.store();
        let settled = lane::work(
            &mut lane_setup(&harness, &mut store, run.id),
            &Programs::new().with("unit", waits_for_the_time_in_its_body),
            Mode::Once,
        )
        .unwrap();
        assert!(
            matches!(settled[0].ended, Err(Stop::Suspended { .. })),
            "{settled:?}"
        );
        let queued = add(&harness, "unit");
        keep_once(&harness, &mut || Ok(()));
        harness.clock.advance(SignedDuration::from_hours(1));
        WaitedAtTheStopTime {
            harness,
            run,
            waited,
            queued,
            until,
            wait_ends,
        }
    }

    fn end_lanes(&self) {
        for lane in ["lane-1", "lane-2"] {
            let job = member_jobs(&self.harness, lane).pop().unwrap();
            self.harness.os.set(&job.name, exited(0));
        }
    }

    fn starts(&self) -> [usize; 2] {
        [
            member_jobs(&self.harness, "lane-1").len(),
            member_jobs(&self.harness, "lane-2").len(),
        ]
    }

    fn work_until_the_lane_stops(&self) -> Vec<lane::Settled> {
        let mut store = self.harness.store();
        let mut setup = lane_setup(&self.harness, &mut store, self.run.id);
        setup.kind = Some(lane::LaneKind::new("items", |_| {
            panic!("a lane past its run's stop time reached its take function")
        }));
        lane::work(
            &mut setup,
            &Programs::new().with("unit", waits_for_the_time_in_its_body),
            Mode::Forever {
                idle: SignedDuration::from_mins(1),
            },
        )
        .unwrap()
    }

    fn closes(&self) {
        self.end_lanes();
        let mut nothing = || Ok(());
        assert_eq!(
            keep_once(&self.harness, &mut nothing),
            Kept::Keeping(self.run.id),
            "the lander is told to stop first"
        );
        assert_eq!(
            keep_once(&self.harness, &mut nothing),
            Kept::Closed(self.run.id)
        );
    }

    fn state_of(&self, unit: tracker::UnitId) -> (State, u32) {
        let (found, _) = Tracker::new(&mut self.harness.store()).show(unit).unwrap();
        (found.state, found.attempt)
    }
}

#[test]
fn a_unit_whose_wait_ends_in_the_grace_period_is_finished_and_nothing_queued_is_claimed() {
    let at_stop = WaitedAtTheStopTime::new(SignedDuration::from_mins(5));
    let listed = at_down(&at_stop.harness, &at_stop.run);
    let [(unit, lane::AtDown::WaitsUntil { until, .. })] = listed.as_slice() else {
        panic!("{listed:?}");
    };
    assert_eq!(
        (*unit, *until),
        (at_stop.waited, at_stop.until + GRACE),
        "down says it goes on if its wait ends in the grace period"
    );
    let settled = at_stop.work_until_the_lane_stops();
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(at_stop.state_of(at_stop.waited), (State::Done, 1));
    assert_eq!(at_stop.state_of(at_stop.queued), (State::Queued, 0));
    let stopped = at_stop.harness.clock.now();
    assert!(
        stopped >= at_stop.wait_ends && stopped < at_stop.until + GRACE,
        "with nothing left waiting the lane stops before the grace period ends, at {stopped}"
    );
    at_stop.closes();
}

#[test]
fn the_keeper_keeps_one_lane_up_through_the_grace_period_while_a_unit_waits() {
    let at_stop = WaitedAtTheStopTime::new(SignedDuration::from_hours(10));
    let mut nothing = || Ok(());
    at_stop.end_lanes();
    for _ in 0..2 {
        assert_eq!(
            keep_once(&at_stop.harness, &mut nothing),
            Kept::Keeping(at_stop.run.id)
        );
        assert_eq!(at_stop.starts(), [2, 1], "one lane is enough to resume it");
    }
    at_stop.harness.clock.advance(GRACE);
    at_stop.closes();
    assert_eq!(at_stop.starts(), [2, 1], "past the grace none is started");
}

#[test]
fn a_wait_that_outlasts_the_grace_period_ends_with_the_lane_and_the_run_says_it_left_it() {
    let at_stop = WaitedAtTheStopTime::new(SignedDuration::from_hours(10));
    let listed = at_down(&at_stop.harness, &at_stop.run);
    assert!(
        matches!(listed.as_slice(), [(unit, lane::AtDown::LeftWaiting { .. })] if *unit == at_stop.waited),
        "{listed:?}"
    );
    let settled = at_stop.work_until_the_lane_stops();
    assert!(settled.is_empty(), "{settled:?}");
    let stopped = at_stop.harness.clock.now();
    let grace_ends = at_stop.until + GRACE;
    assert!(
        stopped >= grace_ends && stopped < grace_ends + SignedDuration::from_mins(2),
        "stopped at {stopped}, the grace period ended at {grace_ends}"
    );
    assert_eq!(at_stop.state_of(at_stop.waited), (State::Waiting, 1));
    assert_eq!(at_stop.state_of(at_stop.queued), (State::Queued, 0));
    at_stop.closes();
    let told = tracker::news(
        &at_stop.harness.sql(),
        tracker::Cursor::START,
        at_stop.harness.clock.now() + SignedDuration::from_mins(1),
        lane::USAGE_LIMIT_ENDED,
    )
    .unwrap();
    let ended: Vec<&str> = told
        .items
        .iter()
        .filter(|item| item.kind == tracker::NewsKind::RunEnded)
        .map(|item| item.says.as_str())
        .collect();
    let (run, unit, at) = (at_stop.run.id, at_stop.waited, at_stop.wait_ends);
    assert_eq!(
        ended,
        [format!(
            "run {run} ended. It left 0 ready to land, 0 stuck, 1 queued and 1 waiting: \"merge the draft\" (unit {unit}) waits on after:{at} \"the clock\": still going (until {at})"
        )]
    );
}

#[test]
fn a_killed_lane_is_started_again_and_one_killed_twice_quickly_is_left_down_until_up() {
    let harness = Harness::new();
    members_run(&harness);
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    );
    let mut nothing = || Ok(());
    assert_eq!(keep_once(&harness, &mut nothing), Kept::Keeping(run.id));
    assert_eq!(member_jobs(&harness, "lane-1").len(), 1);
    assert_eq!(member_jobs(&harness, "lander").len(), 1);
    for kill in 1..=2 {
        let mut store = harness.store();
        let mut waits = tracker::LaneWaits::new(&mut store);
        let until = harness.clock.now() + SignedDuration::from_hours(1);
        for member in ["lane-1", "lander"] {
            waits
                .paused_for_usage(member, until, "the limit", || harness.clock.now())
                .unwrap();
        }
        let lane = member_jobs(&harness, "lane-1").pop().unwrap();
        harness
            .os
            .set(&lane.name, ended(How::Signaled { signal: 9 }));
        harness.clock.advance(SignedDuration::from_mins(3));
        keep_once(&harness, &mut nothing);
        let open: Vec<String> = tracker::open_lane_waits(harness.store().sql().unwrap())
            .unwrap()
            .into_iter()
            .map(|wait| wait.holder)
            .collect();
        assert_eq!(
            open,
            ["lander"],
            "the keeper ends a dead lane's waits, and only its"
        );
        let started = member_jobs(&harness, "lane-1").len();
        if kill == 1 {
            assert_eq!(started, 2, "started again after one death");
        } else {
            assert_eq!(started, 2, "left down after a second quick death");
        }
    }
    let run = Runs::new(&mut harness.store()).get(run.id).unwrap();
    let why = &run.left_down[&1].why;
    assert!(why.contains("lane-1 died 2 times within"), "{why}");
    assert!(why.contains("signal 9"), "{why}");
    keep_once(&harness, &mut nothing);
    assert_eq!(member_jobs(&harness, "lane-1").len(), 2);
    assert_eq!(
        member_jobs(&harness, "lander").len(),
        1,
        "the lander kept running"
    );
    open_run(&harness, Up::default());
    keep_once(&harness, &mut nothing);
    assert_eq!(
        member_jobs(&harness, "lane-1").len(),
        3,
        "up again brings it back"
    );
}

#[test]
fn a_member_that_ended_for_a_moved_store_is_started_again_each_time_and_never_left_down() {
    let harness = Harness::new();
    members_run(&harness);
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    );
    let mut nothing = || Ok(());
    keep_once(&harness, &mut nothing);
    for ended in 1..=3 {
        for member in ["lane-1", "lander"] {
            let job = member_jobs(&harness, member).pop().unwrap();
            harness
                .os
                .set(&job.name, exited(i32::from(os::LOOK_AGAIN_EXIT)));
        }
        harness.clock.advance(SignedDuration::from_mins(1));
        keep_once(&harness, &mut nothing);
        for member in ["lane-1", "lander"] {
            assert_eq!(
                member_jobs(&harness, member).len(),
                ended + 1,
                "{member} is started again after ending for a moved store {ended} times within minutes"
            );
        }
    }
    let run = Runs::new(&mut harness.store()).get(run.id).unwrap();
    assert!(run.left_down.is_empty(), "{:?}", run.left_down);
}

#[test]
fn more_lanes_start_more_and_past_the_stop_time_the_keeper_stops_the_lander_runs_on_down_and_closes()
 {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    members_run(&harness);
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            until: StopTime::At(harness.clock.now() + SignedDuration::from_hours(1)),
            ..Up::default()
        },
    );
    let downs = Arc::new(Mutex::new(0));
    let counted = downs.clone();
    let mut on_down = move || {
        *counted.lock().unwrap() += 1;
        Ok(())
    };
    keep_once(&harness, &mut on_down);
    open_run(
        &harness,
        Up {
            lanes: Some(3),
            ..Up::default()
        },
    );
    keep_once(&harness, &mut on_down);
    for lane in ["lane-1", "lane-2", "lane-3"] {
        assert_eq!(member_jobs(&harness, lane).len(), 1, "{lane}");
    }
    open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    );
    let lane_3 = member_jobs(&harness, "lane-3").pop().unwrap();
    tracker::LaneWaits::new(&mut harness.store())
        .paused_for_usage(
            "lane-3",
            harness.clock.now() + SignedDuration::from_hours(1),
            "the limit",
            || harness.clock.now(),
        )
        .unwrap();
    harness.os.set(&lane_3.name, exited(0));
    keep_once(&harness, &mut on_down);
    assert_eq!(
        member_jobs(&harness, "lane-3").len(),
        1,
        "a lane past the run's lanes that stopped is not started again"
    );
    assert!(
        tracker::open_lane_waits(harness.store().sql().unwrap())
            .unwrap()
            .is_empty(),
        "the keeper ends the waits of a lane past the run's lanes once it is gone"
    );
    harness.clock.advance(SignedDuration::from_hours(2));
    for lane in ["lane-1", "lane-2"] {
        let job = member_jobs(&harness, lane).pop().unwrap();
        harness.os.set(&job.name, exited(0));
    }
    assert_eq!(keep_once(&harness, &mut on_down), Kept::Keeping(run.id));
    assert_eq!(*downs.lock().unwrap(), 0);
    let lander = member_jobs(&harness, "lander").pop().unwrap();
    assert_eq!(lander.state, machines::job::State::Stopping);
    assert_eq!(keep_once(&harness, &mut on_down), Kept::Closed(run.id));
    assert_eq!(*downs.lock().unwrap(), 1);
    assert_eq!(Runs::new(&mut harness.store()).open_run().unwrap(), None);
    assert_eq!(keep_once(&harness, &mut on_down), Kept::NoRun);
    for lane in ["lane-1", "lane-2", "lane-3"] {
        assert_eq!(member_jobs(&harness, lane).len(), 1, "{lane}");
    }
}

#[test]
fn up_after_down_brings_the_lanes_back_and_the_run_stays_open() {
    let harness = Harness::new();
    members_run(&harness);
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    );
    let mut nothing = || Ok(());
    keep_once(&harness, &mut nothing);
    Runs::new(&mut harness.store())
        .down(Some(jiff::SignedDuration::ZERO), harness.clock.now())
        .unwrap();
    let lane = member_jobs(&harness, "lane-1").pop().unwrap();
    harness.os.set(&lane.name, exited(0));
    harness.clock.advance(SignedDuration::from_secs(5));
    keep_once(&harness, &mut nothing);
    assert_eq!(
        member_jobs(&harness, "lane-1").len(),
        1,
        "past the stop time a lane that stopped claiming is not started again"
    );
    open_run(&harness, Up::default());
    harness.clock.advance(SignedDuration::from_secs(5));
    assert_eq!(keep_once(&harness, &mut nothing), Kept::Keeping(run.id));
    assert_eq!(
        member_jobs(&harness, "lane-1").len(),
        2,
        "up after down --now starts the lane again"
    );
    let open = Runs::new(&mut harness.store()).open_run().unwrap().unwrap();
    assert_eq!((open.id, open.until), (run.id, None));
}

const MEMBERS: [&str; 3] = ["lane-1", "lane-2", "lander"];

fn stopped(harness: &Harness) -> usize {
    let count: i64 = harness
        .store()
        .sql()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM transition WHERE machine = 'job' AND event = 'stop'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    usize::try_from(count).unwrap()
}

fn started(harness: &Harness) -> Vec<usize> {
    MEMBERS
        .iter()
        .map(|member| member_jobs(harness, member).len())
        .collect()
}

#[test]
fn a_hold_set_by_hand_stops_no_member_and_its_length_ends_it_across_a_new_keeper() {
    let harness = Harness::new();
    members_run(&harness);
    let run = open_run(
        &harness,
        Up {
            lanes: Some(2),
            ..Up::default()
        },
    );
    let keeps = || {
        harness.clock.advance(SignedDuration::from_mins(1));
        assert_eq!(keep_once(&harness, &mut || Ok(())), Kept::Keeping(run.id));
        let holds = lane::claim_holds(
            &harness.state_dir,
            Some(&run),
            harness.clock.now(),
            &harness.clock.zone(),
        );
        holds.any()
    };
    assert!(!keeps());
    let acting = tracker::Acting::new("overseer-1", "a game").unwrap();
    let hold = |length: Option<SignedDuration>| {
        let now = harness.clock.now();
        let until = length.map(|length| now + length);
        lane::hold_by_hand(&harness.state_dir, run.id, &acting, until, now).unwrap();
    };
    hold(None);
    assert!(keeps());
    lane::go_on(&harness.state_dir, run.id, &acting, harness.clock.now()).unwrap();
    assert!(!keeps());
    hold(Some(SignedDuration::from_secs(90)));
    assert!(keeps());
    assert!(!keeps(), "each look is by a keeper started anew");
    assert_eq!((started(&harness), stopped(&harness)), (vec![1, 1, 1], 0));
}

#[test]
fn a_keeper_on_another_build_than_the_runs_writes_its_own_and_starts_every_member_again_once() {
    let harness = Harness::new();
    members_run(&harness);
    let (first, next) = (support::first_build(), support::next_build());
    let run = open_run(
        &harness,
        Up {
            lanes: Some(2),
            ..Up::default()
        },
    );
    assert_eq!(run.build, None);
    assert_eq!(keep_on(&harness, &first, &first), Kept::Keeping(run.id));
    let on_first = Runs::new(&mut harness.store()).get(run.id).unwrap();
    assert!(on_first.on_build(&first), "{:?}", on_first.build);
    assert_eq!(started(&harness), [1, 1, 1]);
    harness.clock.advance(SignedDuration::from_mins(1));
    keep_on(&harness, &first, &first);
    assert_eq!(
        (started(&harness), stopped(&harness)),
        (vec![1, 1, 1], 0),
        "a keeper on the run's wf build restarts nothing"
    );
    assert_eq!(
        Runs::new(&mut harness.store()).get(run.id).unwrap().build,
        on_first.build,
        "and keeps the time the wf build took charge"
    );
    for moved in 1..=2 {
        let (to, from) = if moved == 1 {
            (&next, &first)
        } else {
            (&first, &next)
        };
        harness.clock.advance(SignedDuration::from_mins(1));
        let moved_at = harness.clock.now();
        keep_on(&harness, to, to);
        let on_to = Runs::new(&mut harness.store()).get(run.id).unwrap();
        assert_eq!(
            on_to.build,
            Some(tracker::RunBuild {
                build: to.clone(),
                since: moved_at,
                schema: Some(store::SCHEMA_VERSION)
            }),
            "the keeper on {to} writes its wf build over {from}'s"
        );
        assert_eq!(stopped(&harness), 3 * moved, "every member is stopped");
        for member in MEMBERS {
            assert_eq!(
                member_jobs(&harness, member).pop().unwrap().state,
                machines::job::State::Stopping,
                "{member}"
            );
        }
        harness.clock.advance(SignedDuration::from_secs(2));
        keep_on(&harness, to, to);
        assert_eq!(
            (started(&harness), stopped(&harness)),
            (vec![moved, moved, moved], 3 * moved),
            "a member still stopping is neither stopped again nor started beside"
        );
        for member in MEMBERS {
            let stopping = member_jobs(&harness, member).pop().unwrap();
            harness
                .os
                .set(&stopping.name, ended(How::Signaled { signal: 15 }));
        }
        harness.clock.advance(SignedDuration::from_secs(2));
        keep_on(&harness, to, to);
        assert_eq!(
            started(&harness),
            [moved + 1, moved + 1, moved + 1],
            "each member is started again once it stopped"
        );
        for member in MEMBERS {
            let stopped = member_jobs(&harness, member)
                .into_iter()
                .nth_back(1)
                .unwrap();
            assert_eq!(
                stopped.ending.map(|ending| ending.ended),
                Some(jobs::Ended::Stopped),
                "{member}"
            );
        }
        harness.clock.advance(SignedDuration::from_secs(2));
        keep_on(&harness, to, to);
        assert_eq!(
            (started(&harness), stopped(&harness)),
            (vec![moved + 1, moved + 1, moved + 1], 3 * moved),
            "a member started on the run's wf build is not moved again"
        );
    }
    let run = Runs::new(&mut harness.store()).get(run.id).unwrap();
    assert!(
        run.left_down.is_empty(),
        "two moves within minutes are not deaths: {:?}",
        run.left_down
    );
}

#[test]
fn a_keeper_given_another_environment_starts_every_member_again_once_and_its_successor_finishes_that()
 {
    let harness = Harness::new();
    harness.os.on_stop(|_| None);
    members_run(&harness);
    let run = open_run(
        &harness,
        Up {
            lanes: Some(2),
            ..Up::default()
        },
    );
    for _ in 0..3 {
        assert_eq!(keep_passing_on(&harness, "a"), Kept::Keeping(run.id));
        harness.clock.advance(SignedDuration::from_mins(1));
    }
    assert_eq!(
        (started(&harness), stopped(&harness)),
        (vec![1, 1, 1], 0),
        "the same environment restarts nothing"
    );
    let on_first = Runs::new(&mut harness.store()).get(run.id).unwrap();

    Runs::new(&mut harness.store())
        .pass_on(&on_first, &"b".repeat(64), || harness.clock.now())
        .unwrap();
    harness.clock.advance(SignedDuration::from_mins(1));
    let left = |run: &Run| {
        lane::lanes_left_from_before_the_move(&mut harness.store(), &*harness.os, run).unwrap()
    };
    let changed = Runs::new(&mut harness.store()).get(run.id).unwrap();
    assert_eq!((left(&on_first), left(&changed)), (0, 2));
    keep_passing_on(&harness, "b");
    assert_eq!(
        stopped(&harness),
        3,
        "a keeper that died once it had recorded the change leaves the restarts to the next one"
    );
    assert_eq!(left(&changed), 0);
    let lane = member_jobs(&harness, "lane-1").pop().unwrap();
    let store = harness.store();
    let why: String = store
        .sql()
        .unwrap()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'job' AND event = 'stop' AND subject = ?1",
            [lane.id.0],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        why.contains("changed the environment") && why.contains("sessions keep running"),
        "{why}"
    );
    for member in MEMBERS {
        let stopping = member_jobs(&harness, member).pop().unwrap();
        assert_eq!(stopping.state, machines::job::State::Stopping, "{member}");
        harness
            .os
            .set(&stopping.name, ended(How::Signaled { signal: 15 }));
    }
    for _ in 0..3 {
        harness.clock.advance(SignedDuration::from_secs(2));
        keep_passing_on(&harness, "b");
        assert_eq!(
            (started(&harness), stopped(&harness)),
            (vec![2, 2, 2], 3),
            "each member is started again once"
        );
    }
    let run = Runs::new(&mut harness.store()).get(run.id).unwrap();
    assert_eq!(run.build, on_first.build, "the run is on the same wf build");
    assert!(run.left_down.is_empty(), "{:?}", run.left_down);
}

#[test]
fn a_run_that_passes_on_another_environment_leaves_the_stack_lander_to_end_itself() {
    let harness = Harness::new();
    let run = a_run_with_a_stack_lander(&harness);
    keep_passing_on(&harness, "a");
    harness.clock.advance(SignedDuration::from_mins(1));
    keep_passing_on(&harness, "b");
    assert_eq!(latest_state(&harness, STACK), machines::job::State::Running);
    let started_at = lane::member_started_at(
        &mut harness.store(),
        &*harness.os,
        run.id,
        &Member::StackLander,
    )
    .unwrap();
    let changed = Runs::new(&mut harness.store()).get(run.id).unwrap();
    assert!(started_at.unwrap() < changed.environment.unwrap().since);
}

#[test]
fn a_keeper_about_to_start_a_member_from_a_file_of_another_build_starts_nothing_and_says_so() {
    let harness = Harness::new();
    members_run(&harness);
    let (first, next) = (support::first_build(), support::next_build());
    let run = open_run(
        &harness,
        Up {
            lanes: Some(2),
            ..Up::default()
        },
    );
    keep_on(&harness, &first, &first);
    assert_eq!(started(&harness), [1, 1, 1]);
    harness.clock.advance(SignedDuration::from_mins(1));
    assert_eq!(
        keep_on(&harness, &first, &next),
        Kept::Keeping(run.id),
        "with nothing to start, the file is not read"
    );
    let lane = member_jobs(&harness, "lane-1").pop().unwrap();
    harness
        .os
        .set(&lane.name, ended(How::Signaled { signal: 9 }));
    harness.clock.advance(SignedDuration::from_mins(1));
    assert_eq!(
        keep_on(&harness, &first, &next),
        Kept::AnotherBuildInstalled {
            run: run.id,
            file: std::path::PathBuf::from("member"),
            installed: next.clone(),
        }
    );
    assert_eq!(
        started(&harness),
        [1, 1, 1],
        "nothing is started from a wf build the keeper is not"
    );
    assert_eq!(stopped(&harness), 0);
    harness.clock.advance(SignedDuration::from_secs(5));
    assert_eq!(keep_on(&harness, &next, &next), Kept::Keeping(run.id));
    assert_eq!(
        started(&harness),
        [2, 1, 1],
        "the keeper on the installed wf build starts the dead lane"
    );
    assert_eq!(
        stopped(&harness),
        2,
        "and moves the lane and lander still on the old wf build"
    );
    harness.clock.advance(SignedDuration::from_secs(2));
    keep_on(&harness, &next, &next);
    assert_eq!(
        (started(&harness), stopped(&harness)),
        (vec![2, 1, 1], 2),
        "the lane started in the round the run moved is on its wf build and is not moved"
    );
}

fn a_file_unread_at_the_stop_time(lander_alive: bool) {
    let harness = Harness::new();
    harness.os.on_stop(|_| None);
    members_run(&harness);
    let first = support::first_build();
    let unit = add(&harness, "unit");
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            until: StopTime::At(harness.clock.now() + SignedDuration::from_hours(1)),
            ..Up::default()
        },
    );
    keep_on(&harness, &first, &first);
    let claimed = Tracker::new(&mut harness.store())
        .claim(LANE, support::TTL, harness.clock.now())
        .unwrap()
        .unwrap();
    assert_eq!(claimed.unit.id, unit);
    let lane = member_jobs(&harness, "lane-1").pop().unwrap();
    harness
        .os
        .set(&lane.name, ended(How::Signaled { signal: 9 }));
    if !lander_alive {
        let lander = member_jobs(&harness, "lander").pop().unwrap();
        harness.os.set(&lander.name, exited(0));
    }
    harness.clock.advance(SignedDuration::from_hours(2));
    let kept = keep_with_file_unread(&harness);
    let run = Runs::new(&mut harness.store()).get(run.id).unwrap();
    let why = &run.left_down[&1].why;
    assert!(
        why.contains("cannot read member to learn its wf build (No such file or directory")
            && why.contains("Install the factory, then run up again"),
        "{why}"
    );
    assert_eq!(
        member_jobs(&harness, "lane-1").len(),
        1,
        "nothing unread is started"
    );
    let lander = member_jobs(&harness, "lander").pop().unwrap();
    if lander_alive {
        assert_eq!(kept, Kept::Keeping(run.id));
        assert_eq!(
            lander.state,
            machines::job::State::Stopping,
            "the lander past the stop time is stopped in the same round"
        );
    } else {
        assert_eq!(
            kept,
            Kept::Closed(run.id),
            "the run past its stop time closes in the same round"
        );
    }
}

#[test]
fn a_member_whose_file_cannot_be_read_is_left_down_saying_why_and_the_round_stops_the_lander() {
    a_file_unread_at_the_stop_time(true);
}

#[test]
fn a_member_whose_file_cannot_be_read_is_left_down_saying_why_and_the_round_closes_the_run() {
    a_file_unread_at_the_stop_time(false);
}

#[test]
fn deaths_before_the_run_moved_to_a_build_do_not_count_against_it() {
    let harness = Harness::new();
    members_run(&harness);
    let (first, next) = (support::first_build(), support::next_build());
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    );
    keep_on(&harness, &first, &first);
    let kill_lane = |harness: &Harness| {
        let lane = member_jobs(harness, "lane-1").pop().unwrap();
        harness
            .os
            .set(&lane.name, ended(How::Signaled { signal: 9 }));
        harness.clock.advance(SignedDuration::from_mins(1));
    };
    kill_lane(&harness);
    keep_on(&harness, &first, &first);
    assert_eq!(member_jobs(&harness, "lane-1").len(), 2);
    kill_lane(&harness);
    keep_on(&harness, &next, &next);
    assert_eq!(
        member_jobs(&harness, "lane-1").len(),
        3,
        "two quick deaths on the wf build before do not leave the lane down on the one after"
    );
    kill_lane(&harness);
    keep_on(&harness, &next, &next);
    assert_eq!(member_jobs(&harness, "lane-1").len(), 4);
    kill_lane(&harness);
    keep_on(&harness, &next, &next);
    assert_eq!(member_jobs(&harness, "lane-1").len(), 4);
    let run = Runs::new(&mut harness.store()).get(run.id).unwrap();
    assert!(
        run.left_down[&1].why.contains("lane-1 died 2 times within"),
        "{:?}",
        run.left_down
    );
}

fn kill(harness: &Harness, member: &str) {
    let job = member_jobs(harness, member).pop().unwrap();
    harness
        .os
        .set(&job.name, ended(How::Signaled { signal: 9 }));
}

fn dies_twice_at_once(harness: &Harness, members: &[&str]) {
    for _ in 0..2 {
        for member in members {
            kill(harness, member);
        }
        harness.clock.advance(SignedDuration::from_secs(5));
        keep_once(harness, &mut || Ok(()));
    }
}

fn starts(harness: &Harness, members: &[&str]) -> Vec<usize> {
    members
        .iter()
        .map(|member| member_jobs(harness, member).len())
        .collect()
}

fn minutes_until_it_is_tried(harness: &Harness, members: &[&str]) -> i64 {
    let left_down_at = harness.clock.now();
    let run = Runs::new(&mut harness.store()).open_run().unwrap().unwrap();
    let next = run.next_try(1, left_down_at).unwrap();
    let before = starts(harness, members);
    harness
        .clock
        .advance(next.duration_since(left_down_at) - SignedDuration::from_secs(1));
    keep_once(harness, &mut || Ok(()));
    assert_eq!(starts(harness, members), before, "tried before its time");
    harness.clock.advance(SignedDuration::from_secs(1));
    keep_once(harness, &mut || Ok(()));
    let after: Vec<usize> = before.iter().map(|starts| starts + 1).collect();
    assert_eq!(starts(harness, members), after, "not tried at its time");
    next.duration_since(left_down_at).as_mins()
}

fn a_run_of_one_lane(harness: &Harness, until: StopTime) -> Run {
    members_run(harness);
    let run = open_run(
        harness,
        Up {
            lanes: Some(1),
            until,
            ..Up::default()
        },
    );
    keep_once(harness, &mut || Ok(()));
    run
}

#[test]
fn a_lane_and_a_lander_that_always_die_at_once_are_tried_after_a_doubling_pause_all_day() {
    let harness = Harness::new();
    let run = a_run_of_one_lane(&harness, StopTime::Keep);
    let both = ["lane-1", "lander"];
    let day_ends = harness.clock.now() + SignedDuration::from_hours(24);
    let mut pauses = Vec::new();
    loop {
        dies_twice_at_once(&harness, &both);
        pauses.push(minutes_until_it_is_tried(&harness, &both));
        if harness.clock.now() > day_ends {
            pauses.pop();
            break;
        }
    }
    assert_eq!(pauses[..5], [10, 20, 40, 80, 120]);
    assert!(
        pauses[5..].iter().all(|minutes| *minutes == 120),
        "{pauses:?}"
    );
    assert!((13..=15).contains(&pauses.len()), "{} tries", pauses.len());
    let store = harness.store();
    let tries = store
        .transitions("seat", 1)
        .unwrap()
        .into_iter()
        .filter(|moved| moved.event == "retry" && moved.detail["run"] == run.id.0)
        .count();
    assert_eq!(tries, pauses.len() + 1, "each try is logged");
}

#[test]
fn a_lane_that_outlives_its_try_waits_ten_minutes_again_and_up_needs_no_wait() {
    let harness = Harness::new();
    a_run_of_one_lane(&harness, StopTime::Keep);
    let lane = ["lane-1"];
    for minutes in [10, 20] {
        dies_twice_at_once(&harness, &lane);
        assert_eq!(minutes_until_it_is_tried(&harness, &lane), minutes);
    }
    harness.clock.advance(SignedDuration::from_mins(11));
    kill(&harness, "lane-1");
    keep_once(&harness, &mut || Ok(()));
    dies_twice_at_once(&harness, &lane);
    assert_eq!(minutes_until_it_is_tried(&harness, &lane), 10);
    dies_twice_at_once(&harness, &lane);
    let down = starts(&harness, &lane)[0];
    open_run(&harness, Up::default());
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(starts(&harness, &lane), [down + 1]);
    dies_twice_at_once(&harness, &lane);
    assert_eq!(minutes_until_it_is_tried(&harness, &lane), 10);
}

fn dies_after_a_night_asleep(harness: &Harness, member: &str) {
    let night = SignedDuration::from_hours(8);
    let job = member_jobs(harness, member).pop().unwrap();
    harness.clock.advance(SignedDuration::from_secs(5));
    harness.clock.suspend(night);
    let Observed::Ended(end) = ended(How::Signaled { signal: 9 }) else {
        unreachable!("ended is an end");
    };
    harness.os.set(
        &job.name,
        Observed::Ended(os::End {
            asleep: Some(night.unsigned_abs()),
            ..end
        }),
    );
    keep_once(harness, &mut || Ok(()));
}

#[test]
fn a_lane_that_slept_through_the_night_and_died_after_seconds_of_work_died_fast() {
    let harness = Harness::new();
    let run = a_run_of_one_lane(&harness, StopTime::Keep);
    for _ in 0..2 {
        dies_after_a_night_asleep(&harness, LANE);
    }
    let run = Runs::new(&mut harness.store()).get(run.id).unwrap();
    let why = &run.left_down[&1].why;
    assert!(why.contains("lane-1 died 2 times within"), "{why}");
}

#[test]
fn a_lane_outlives_its_retry_only_by_time_it_was_awake() {
    let harness = Harness::new();
    let run = a_run_of_one_lane(&harness, StopTime::Keep);
    let is_on_trial = || {
        let run = Runs::new(&mut harness.store()).get(run.id).unwrap();
        run.retrying.contains_key(&1)
    };
    dies_twice_at_once(&harness, &[LANE]);
    minutes_until_it_is_tried(&harness, &[LANE]);
    dies_after_a_night_asleep(&harness, LANE);
    assert!(is_on_trial(), "one that ended lived for seconds");

    let night = SignedDuration::from_hours(8);
    let running = member_jobs(&harness, LANE).pop().unwrap();
    harness.os.set_asleep(&running.name, night.unsigned_abs());
    harness.clock.suspend(night);
    keep_once(&harness, &mut || Ok(()));
    assert!(is_on_trial(), "one that still runs was awake for no time");
    harness.clock.advance(SignedDuration::from_mins(10));
    keep_once(&harness, &mut || Ok(()));
    assert!(!is_on_trial(), "ten minutes awake outlive a retry");
}

#[test]
fn a_lane_left_down_is_not_tried_once_its_run_reached_its_stop_time() {
    let harness = Harness::new();
    let until = harness.clock.now() + SignedDuration::from_mins(5);
    let run = a_run_of_one_lane(&harness, StopTime::At(until));
    dies_twice_at_once(&harness, &["lane-1", "lander"]);
    let before = starts(&harness, &["lane-1", "lander"]);
    harness.clock.advance(SignedDuration::from_mins(11));
    assert_eq!(
        keep_once(&harness, &mut || Ok(())),
        Kept::Closed(run.id),
        "a seat with a try to come does not hold the run open"
    );
    assert_eq!(starts(&harness, &["lane-1", "lander"]), before);
}

#[test]
fn a_lane_whose_file_could_not_be_read_stays_down_until_up() {
    let harness = Harness::new();
    a_run_of_one_lane(&harness, StopTime::Keep);
    kill(&harness, "lane-1");
    keep_with_file_unread(&harness);
    for _ in 0..3 {
        harness.clock.advance(SignedDuration::from_hours(12));
        keep_once(&harness, &mut || Ok(()));
        assert_eq!(starts(&harness, &["lane-1"]), [1]);
    }
    open_run(&harness, Up::default());
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(starts(&harness, &["lane-1"]), [2]);
}

const STACK: &str = "stack-lander";

fn a_run_with_a_stack_lander(harness: &Harness) -> Run {
    harness.os.on_stop(|_| Some(Observed::Absent));
    members_run(harness);
    let run = open_run(
        harness,
        Up {
            lanes: Some(1),
            stack_lander: Some(true),
            ..Up::default()
        },
    );
    keep_once(harness, &mut || Ok(()));
    assert_eq!(starts(harness, &["lane-1", "lander", STACK]), [1, 1, 1]);
    run
}

fn latest_state(harness: &Harness, member: &str) -> machines::job::State {
    member_jobs(harness, member).pop().unwrap().state
}

fn a_stack_gate_runs(harness: &Harness, tag: &str) -> jobs::JobId {
    let command = format!("gate {tag}");
    harness.check_ends(
        &command,
        vec![Observed::Running {
            pid: 8,
            memory_in_use: None,
        }],
    );
    let request = Request {
        command: command.split(' ').map(String::from).collect(),
        tag: Some(format!("{tag}a3f1c5:0")),
        ..launch_for(harness)(
            Member::StackLander,
            &Runs::new(&mut harness.store()).open_run().unwrap().unwrap(),
        )
    };
    let mut store = harness.store();
    let mut jobs = jobs::Jobs::new(&mut store, &*harness.os);
    let now = harness.clock.now();
    let id = jobs.launch(&request, STACK, now).unwrap().id;
    jobs.observe(id, now).unwrap().id
}

fn job_state(harness: &Harness, id: jobs::JobId) -> machines::job::State {
    let mut store = harness.store();
    jobs::Jobs::new(&mut store, &*harness.os)
        .show(id)
        .unwrap()
        .0
        .state
}

#[test]
fn only_a_run_told_to_keeps_a_stack_lander_and_one_told_not_to_starts_no_other() {
    let harness = Harness::new();
    a_run_of_one_lane(&harness, StopTime::Keep);
    assert_eq!(starts(&harness, &[STACK]), [0]);
    let told = |stack_lander| Up {
        stack_lander,
        ..Up::default()
    };
    open_run(&harness, told(Some(true)));
    keep_once(&harness, &mut || Ok(()));
    open_run(&harness, told(None));
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(starts(&harness, &["lane-1", "lander", STACK]), [1, 1, 1]);
    open_run(&harness, told(Some(false)));
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(
        latest_state(&harness, STACK),
        machines::job::State::Running,
        "it ends itself once the gate it runs has landed what it can"
    );
    let ended = member_jobs(&harness, STACK).pop().unwrap();
    harness
        .os
        .set(&ended.name, exited(i32::from(os::LOOK_AGAIN_EXIT)));
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(starts(&harness, &["lane-1", "lander", STACK]), [1, 1, 1]);
}

#[test]
fn a_killed_stack_lander_is_started_again_and_its_seat_waits_and_is_tried_as_a_lanes_is() {
    let harness = Harness::new();
    let run = a_run_with_a_stack_lander(&harness);
    dies_twice_at_once(&harness, &[STACK]);
    assert_eq!(starts(&harness, &["lane-1", "lander", STACK]), [1, 1, 2]);
    let left = Runs::new(&mut harness.store()).get(run.id).unwrap();
    let why = &left.left_down[&tracker::STACK_LANDER_SEAT].why;
    assert!(why.starts_with("stack-lander died 2 times"), "{why}");
    harness.clock.advance(SignedDuration::from_mins(10));
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(starts(&harness, &[STACK]), [3]);
}

#[test]
fn a_run_that_moves_to_another_build_leaves_the_stack_lander_to_end_itself_and_starts_it_from_there()
 {
    let harness = Harness::new();
    let run = a_run_with_a_stack_lander(&harness);
    let next = support::next_build();
    harness.clock.advance(SignedDuration::from_mins(1));
    for _ in 0..3 {
        keep_on(&harness, &next, &next);
        harness.clock.advance(SignedDuration::from_mins(1));
    }
    assert_eq!(
        starts(&harness, &["lane-1", "lander", STACK]),
        [2, 2, 1],
        "stopping it could lose a gate that just passed"
    );
    assert_eq!(latest_state(&harness, STACK), machines::job::State::Running);
    for starts_after in [2, 3] {
        let ended = member_jobs(&harness, STACK).pop().unwrap();
        harness
            .os
            .set(&ended.name, exited(i32::from(os::LOOK_AGAIN_EXIT)));
        keep_on(&harness, &next, &next);
        assert_eq!(starts(&harness, &[STACK]), [starts_after]);
    }
    let run = Runs::new(&mut harness.store()).get(run.id).unwrap();
    assert!(run.left_down.is_empty(), "{:?}", run.left_down);
}

#[test]
fn a_run_told_to_move_starts_no_stack_lander_from_the_build_it_leaves() {
    let harness = Harness::new();
    a_run_with_a_stack_lander(&harness);
    let next = support::next_build();
    let onto = tracker::Onto {
        build: next.clone(),
        replayed: None,
    };
    Runs::new(&mut harness.store())
        .onto(onto)
        .up(&Up::default(), harness.clock.now())
        .unwrap();
    let ended = member_jobs(&harness, STACK).pop().unwrap();
    harness
        .os
        .set(&ended.name, exited(i32::from(os::LOOK_AGAIN_EXIT)));
    for _ in 0..2 {
        harness.clock.advance(SignedDuration::from_mins(1));
        keep_once(&harness, &mut || Ok(()));
    }
    assert_eq!(starts(&harness, &["lane-1", "lander", STACK]), [1, 1, 1]);
    keep_on(&harness, &next, &next);
    assert_eq!(starts(&harness, &[STACK]), [2]);
}

#[test]
fn down_keeps_the_stack_lander_while_a_lane_is_up_then_stops_it_and_closes_once_it_has_ended() {
    let harness = Harness::new();
    let run = a_run_with_a_stack_lander(&harness);
    Runs::new(&mut harness.store())
        .down(None, harness.clock.now())
        .unwrap();
    harness.clock.advance(SignedDuration::from_mins(1));
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(latest_state(&harness, STACK), machines::job::State::Running);
    let lane = member_jobs(&harness, "lane-1").pop().unwrap();
    harness.os.set(&lane.name, exited(0));
    assert_eq!(
        keep_once(&harness, &mut || Ok(())),
        Kept::Keeping(run.id),
        "it is still stopping"
    );
    assert_eq!(
        latest_state(&harness, STACK),
        machines::job::State::Stopping
    );
    assert_eq!(keep_once(&harness, &mut || Ok(())), Kept::Closed(run.id));
    assert_eq!(starts(&harness, &["lane-1", "lander", STACK]), [1, 1, 1]);
}

#[test]
fn down_now_stops_the_stack_lander_though_a_lane_is_still_up() {
    let harness = Harness::new();
    a_run_with_a_stack_lander(&harness);
    Runs::new(&mut harness.store())
        .down(Some(jiff::SignedDuration::ZERO), harness.clock.now())
        .unwrap();
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(
        latest_state(&harness, "lane-1"),
        machines::job::State::Running
    );
    assert_eq!(
        latest_state(&harness, STACK),
        machines::job::State::Stopping
    );
}

#[test]
fn a_run_stops_the_gate_its_stack_lander_left_when_no_other_takes_over_and_only_then_closes() {
    let harness = Harness::new();
    let run = a_run_with_a_stack_lander(&harness);
    let its_own = a_stack_gate_runs(&harness, &lane::stack_gate_tag(run.id));
    let by_hand = a_stack_gate_runs(&harness, lane::STACK_GATE_TAG);
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(
        job_state(&harness, its_own),
        machines::job::State::Running,
        "a living stack lander keeps its gate"
    );
    Runs::new(&mut harness.store())
        .down(Some(jiff::SignedDuration::ZERO), harness.clock.now())
        .unwrap();
    let lane = member_jobs(&harness, "lane-1").pop().unwrap();
    harness.os.set(&lane.name, exited(0));
    for member in ["lander", STACK] {
        kill(&harness, member);
    }
    assert_eq!(keep_once(&harness, &mut || Ok(())), Kept::Keeping(run.id));
    assert_eq!(job_state(&harness, its_own), machines::job::State::Stopping);
    assert_eq!(keep_once(&harness, &mut || Ok(())), Kept::Closed(run.id));
    assert_eq!(
        job_state(&harness, by_hand),
        machines::job::State::Running,
        "one started by hand is not the run's to stop"
    );
}

fn records_first(
    harness: &Harness,
    os: &test_services::Scripted,
    name: &os::JobName,
    other_stops_it: bool,
) {
    let mut store = harness.store();
    let mut jobs = jobs::Jobs::new(&mut store, os);
    let job = jobs.by_name(name).unwrap().unwrap();
    assert_eq!(job.state, machines::job::State::Running);
    let now = harness.clock.now();
    if other_stops_it {
        jobs.stop(job.id, "owner", "", now).unwrap();
    } else {
        os.set(name, exited(0));
        jobs.observe(job.id, now).unwrap();
    }
}

#[test]
fn a_member_another_process_saw_end_or_stopped_first_is_no_error_for_the_keeper_stopping_it() {
    for (other_stops_it, recorded) in [
        (false, machines::job::State::Exited),
        (true, machines::job::State::Stopping),
    ] {
        let harness = Harness::new();
        let run = a_run_with_a_stack_lander(&harness);
        keep_once(&harness, &mut || Ok(()));
        Runs::new(&mut harness.store())
            .down(Some(jiff::SignedDuration::ZERO), harness.clock.now())
            .unwrap();
        let member = member_jobs(&harness, STACK).pop().unwrap().name;
        let os = AnotherLooksFirst::after(&harness.os, |os| {
            records_first(&harness, os, &member, other_stops_it);
        })
        .once(|looked_at| *looked_at == member);
        assert_eq!(
            keep_once_through(&harness, &os, &mut || Ok(())),
            Kept::Keeping(run.id)
        );
        assert!(os.has_acted());
        assert_eq!(latest_state(&harness, STACK), recorded);
    }
}

#[test]
fn a_stack_gate_another_process_saw_end_or_stopped_first_is_no_error_for_the_keeper_stopping_it() {
    for (other_stops_it, recorded) in [
        (false, machines::job::State::Exited),
        (true, machines::job::State::Stopping),
    ] {
        let harness = Arc::new(Harness::new());
        let run = a_run_with_a_stack_lander(&harness);
        let tag = lane::stack_gate_tag(run.id);
        let [first, second] =
            ["first:", "second:"].map(|gate| a_stack_gate_runs(&harness, &format!("{tag}{gate}")));
        let name_of = |id| {
            jobs::load_job(harness.store().sql().unwrap(), id)
                .unwrap()
                .name
        };
        let (first_name, second_name) = (name_of(first), name_of(second));
        kill(&harness, STACK);
        open_run(
            &harness,
            Up {
                stack_lander: Some(false),
                ..Up::default()
            },
        );
        let hooked = Arc::downgrade(&harness);
        harness.os.on_stop(move |stopped| {
            if *stopped == first_name {
                let harness = hooked.upgrade().unwrap();
                records_first(&harness, &harness.os, &second_name, other_stops_it);
            }
            Some(Observed::Absent)
        });
        assert_eq!(keep_once(&harness, &mut || Ok(())), Kept::Keeping(run.id));
        assert_eq!(job_state(&harness, first), machines::job::State::Stopping);
        assert_eq!(job_state(&harness, second), recorded);
    }
}

fn start_goal_lane(harness: &Harness, label: &str) -> tracker::GoalLane {
    let lane = Runs::new(&mut harness.store())
        .acting(&tracker::Acting::new("overseer-1", "slow checks").unwrap())
        .start_goal_lane(
            &tracker::NewGoalLane {
                name: "trim-tests",
                label,
                kind: None,
                goal: "tests under 1475 seconds",
                reading: None,
            },
            harness.clock.now(),
        )
        .unwrap();
    harness.check_ends(
        &format!("member {}", lane.holder),
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    lane
}

fn goal_lane_state(harness: &Harness, run: RunId) -> machines::goal_lane::State {
    Runs::new(&mut harness.store()).goal_lanes(run).unwrap()[0].state
}

#[test]
fn a_goal_lane_is_started_again_when_killed_and_from_the_new_build_when_the_run_moves() {
    let harness = Harness::new();
    members_run(&harness);
    let (first, next) = (support::first_build(), support::next_build());
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    );
    keep_on(&harness, &first, &first);
    let lane = start_goal_lane(&harness, "slow");
    harness.clock.advance(SignedDuration::from_mins(11));
    keep_on(&harness, &first, &first);
    assert_eq!(starts(&harness, &["lane-1", &lane.holder]), [1, 1]);
    kill(&harness, &lane.holder);
    harness.clock.advance(SignedDuration::from_secs(5));
    keep_on(&harness, &first, &first);
    assert_eq!(starts(&harness, &["lane-1", &lane.holder]), [1, 2]);
    harness.clock.advance(SignedDuration::from_mins(1));
    keep_on(&harness, &next, &next);
    let old = member_jobs(&harness, &lane.holder).pop().unwrap();
    assert_eq!(old.state, machines::job::State::Stopping);
    let moved = Runs::new(&mut harness.store()).get(run.id).unwrap();
    harness
        .os
        .set(&old.name, ended(How::Signaled { signal: 15 }));
    harness.clock.advance(SignedDuration::from_secs(5));
    keep_on(&harness, &next, &next);
    let new = member_jobs(&harness, &lane.holder).pop().unwrap();
    assert_ne!(new.id, old.id);
    assert!(new.launched_at > moved.build.unwrap().since);
}

#[test]
fn an_ended_goal_lane_is_kept_up_while_it_holds_a_unit_and_is_gone_once_it_holds_none() {
    let harness = Harness::new();
    members_run(&harness);
    let unit = add(&harness, "unit");
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    );
    let lane = start_goal_lane(&harness, "slow");
    keep_once(&harness, &mut || Ok(()));
    let claim = Tracker::new(&mut harness.store())
        .claim(
            &lane.holder,
            SignedDuration::from_hours(1),
            harness.clock.now(),
        )
        .unwrap()
        .unwrap();
    Runs::new(&mut harness.store())
        .end_goal_lane("trim-tests", harness.clock.now())
        .unwrap();
    kill(&harness, &lane.holder);
    harness.clock.advance(SignedDuration::from_secs(5));
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(starts(&harness, &[&lane.holder]), [2]);
    assert_eq!(
        goal_lane_state(&harness, run.id),
        machines::goal_lane::State::Ending
    );
    Tracker::new(&mut harness.store())
        .finish(unit, claim.attempt, "through", harness.clock.now())
        .unwrap();
    let job = member_jobs(&harness, &lane.holder).pop().unwrap();
    harness.os.set(&job.name, exited(0));
    harness.clock.advance(SignedDuration::from_secs(5));
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(starts(&harness, &[&lane.holder]), [2]);
    assert_eq!(
        goal_lane_state(&harness, run.id),
        machines::goal_lane::State::Ended
    );
}

#[test]
fn the_end_of_the_hours_stops_no_member_and_a_stop_time_within_them_closes_the_run() {
    let ten: jiff::Timestamp = "2026-12-01T22:00:00Z".parse().unwrap();
    let harness = Harness::at(ten);
    members_run(&harness);
    let up = |until| Up {
        lanes: Some(2),
        hours: tracker::ClaimHours::Within("22:00-08:00".parse().unwrap()),
        until,
        ..Up::default()
    };
    let run = open_run(&harness, up(StopTime::Keep));
    for _ in 0..24 {
        assert_eq!(keep_once(&harness, &mut || Ok(())), Kept::Keeping(run.id));
        harness.clock.advance(SignedDuration::from_hours(1));
    }
    assert_eq!((started(&harness), stopped(&harness)), (vec![1, 1, 1], 0));
    open_run(
        &harness,
        up(StopTime::At(
            harness.clock.now() + SignedDuration::from_hours(1),
        )),
    );
    harness.clock.advance(SignedDuration::from_hours(1));
    for lane in ["lane-1", "lane-2"] {
        let job = member_jobs(&harness, lane).pop().unwrap();
        harness.os.set(&job.name, exited(0));
    }
    assert_eq!(
        keep_once(&harness, &mut || Ok(())),
        Kept::Keeping(run.id),
        "the lander is told to stop first"
    );
    let lander = member_jobs(&harness, "lander").pop().unwrap();
    harness.os.set(&lander.name, exited(0));
    assert_eq!(keep_once(&harness, &mut || Ok(())), Kept::Closed(run.id));
}

fn ask_to_restart(harness: &Harness, run: RunId, names: &[&str]) -> Restarts {
    let mut store = harness.store();
    let run = Runs::new(&mut store).get(run).unwrap();
    let members = names
        .iter()
        .map(|name| Member::named(&mut store, name).unwrap().unwrap())
        .collect();
    let acting = tracker::Acting::new("overseer-2", "it hangs").unwrap();
    let now = harness.clock.now();
    Restarts::ask(&mut store, &*harness.os, &run, members, &acting, now).unwrap()
}

fn returned(harness: &Harness, asked: &Restarts) -> Vec<Returned> {
    asked
        .look(&mut harness.store(), &*harness.os)
        .unwrap()
        .into_values()
        .collect()
}

fn back_as(harness: &Harness, member: &str) -> Returned {
    Returned::Back {
        job: member_jobs(harness, member).pop().unwrap().name.to_string(),
    }
}

fn waits_as(returned: &[Returned], says: &str) {
    assert!(
        matches!(returned, [Returned::NotYet { why }] if why.contains(says)),
        "{returned:?} does not wait since {says:?}"
    );
}

#[test]
fn a_lane_restart_names_the_operator_in_the_stop_reason_and_keeps_the_stored_actor() {
    for (acting, actor, reason) in [
        (
            tracker::Acting::default(),
            "owner",
            "the operator restarts it; its sessions keep running",
        ),
        (
            tracker::Acting::new("overseer-2", "it hangs").unwrap(),
            "overseer-2",
            "overseer-2 restarts it (it hangs); its sessions keep running",
        ),
    ] {
        let harness = Harness::new();
        let run = a_run_of_one_lane(&harness, StopTime::Keep);
        let job = member_jobs(&harness, LANE).pop().unwrap();
        Restarts::ask(
            &mut harness.store(),
            &*harness.os,
            &run,
            vec![Member::Lane(1)],
            &acting,
            harness.clock.now(),
        )
        .unwrap();
        keep_once(&harness, &mut || Ok(()));

        let mut store = harness.store();
        let run = Runs::new(&mut store).get(run.id).unwrap();
        assert_eq!(run.restarts[&1].by, actor, "keep the stored restart actor");
        let stop = store
            .transitions("job", job.id.0)
            .unwrap()
            .into_iter()
            .find(|change| change.event == "stop")
            .unwrap();
        assert_eq!(stop.note, reason, "use actor_in_words in the stop reason");
    }
}

#[test]
fn a_restarted_lanes_process_is_replaced_while_its_session_runs_on_and_its_attempt_ends_it() {
    support::quiet_crashes();
    let harness = Arc::new(Harness::new());
    harness.os.on_stop(|_| Some(Observed::Absent));
    members_run(&harness);
    let unit = add(&harness, "unit");
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    )
    .id;
    keep_once(&harness, &mut || Ok(()));
    sessions_run_on(&harness);
    let asked = Arc::new(Mutex::new(None));
    let in_flight = |harness: &Harness| {
        lane::sessions_in_flight(&mut harness.store(), &*harness.os, harness.clock.now()).unwrap()
    };

    let (kept, asks) = (harness.clone(), asked.clone());
    harness.clock.on_sleep(move |_| {
        if in_flight(&kept).is_empty() {
            return;
        }
        let restarts = ask_to_restart(&kept, run, &[LANE]);
        waits_as(&returned(&kept, &restarts), "has not ended yet");
        for _ in 0..2 {
            keep_once(&kept, &mut || Ok(()));
        }
        waits_as(&returned(&kept, &restarts), "has not run its first look");
        *asks.lock().unwrap() = Some(restarts);
        std::panic::panic_any(support::CRASH);
    });
    let mut store = harness.store();
    let old_process = catch_unwind(AssertUnwindSafe(|| {
        lane::work(
            &mut lane_setup(&harness, &mut store, run),
            &Programs::new().with("unit", finishes_once_its_session_ends),
            Mode::UntilEmpty,
        )
    }));
    assert!(old_process.is_err());
    let asked = asked.lock().unwrap().take().unwrap();
    assert_eq!(starts(&harness, &[LANE, "lander"]), [2, 1]);
    let processes = member_jobs(&harness, LANE);
    assert_eq!(processes[0].state, machines::job::State::Stopped);
    assert!(is_up(&harness, LANE));
    let sessions = in_flight(&harness);
    assert_eq!(sessions.len(), 1, "its session was not stopped");
    let session = sessions[0].job.name.clone();

    let kept = harness.clone();
    let settled = work_while_kept(&harness, (run, finishes_once_its_session_ends), move || {
        assert_eq!(returned(&kept, &asked), [back_as(&kept, LANE)]);
        keep_once(&kept, &mut || Ok(()));
        kept.os.set(&session, exited(0));
    });
    assert_eq!(settled.len(), 1, "{settled:?}");
    let (found, moves) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!((found.state, found.attempt), (State::Done, 1), "{moves:?}");
    let sessions: i64 = harness
        .sql()
        .query_row(
            "SELECT count(*) FROM effect WHERE kind = 'session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(sessions, 1, "the new process took over the same session");
    assert_eq!(starts(&harness, &[LANE]), [2]);
}

#[test]
fn restarts_within_a_minute_leave_no_seat_down() {
    let harness = Harness::new();
    harness
        .os
        .on_stop(|_| Some(ended(How::Signaled { signal: 9 })));
    members_run(&harness);
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    )
    .id;
    let both = [LANE, "lander"];
    keep_once(&harness, &mut || Ok(()));
    for restarted in 1..=3 {
        ask_to_restart(&harness, run, &both);
        for _ in 0..2 {
            harness.clock.advance(SignedDuration::from_secs(5));
            keep_once(&harness, &mut || Ok(()));
        }
        assert_eq!(starts(&harness, &both), [1 + restarted; 2]);
        assert!(both.iter().all(|member| is_up(&harness, member)));
    }
    let run = Runs::new(&mut harness.store()).get(run).unwrap();
    assert!(run.left_down.is_empty(), "{:?}", run.left_down);
}

#[test]
fn a_restart_starts_a_seat_left_down_and_counts_its_quick_deaths_from_nothing() {
    let harness = Harness::new();
    members_run(&harness);
    let run = a_run_of_one_lane(&harness, StopTime::Keep).id;
    let left_down = || {
        let run = Runs::new(&mut harness.store()).get(run).unwrap();
        run.left_down.contains_key(&1)
    };
    dies_twice_at_once(&harness, &[LANE]);
    assert!(left_down());
    let before = starts(&harness, &[LANE])[0];
    let asked = ask_to_restart(&harness, run, &[LANE]);
    assert!(!left_down());
    waits_as(
        &returned(&harness, &asked),
        "has not started its new process",
    );
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(starts(&harness, &[LANE]), [before + 1]);
    let dies = || {
        kill(&harness, LANE);
        harness.clock.advance(SignedDuration::from_secs(5));
        keep_once(&harness, &mut || Ok(()));
    };
    dies();
    assert_eq!(
        starts(&harness, &[LANE]),
        [before + 2],
        "one death after a restart is only one"
    );
    let said = returned(&harness, &asked);
    assert!(
        matches!(said.as_slice(), [Returned::Failed { why }] if why.contains("ended before its first look") && why.contains("signal 9")),
        "{said:?}"
    );
    dies();
    assert_eq!(starts(&harness, &[LANE]), [before + 2]);
    assert!(left_down());
    let said = returned(&harness, &asked);
    assert!(
        matches!(said.as_slice(), [Returned::Failed { why }] if why.contains("died 2 times")),
        "{said:?}"
    );
}

#[test]
fn a_restarted_stack_lander_is_left_to_end_itself_and_then_started_again() {
    let harness = Harness::new();
    let run = a_run_with_a_stack_lander(&harness).id;
    let asked = ask_to_restart(&harness, run, &[STACK]);
    for _ in 0..3 {
        harness.clock.advance(SignedDuration::from_mins(1));
        keep_once(&harness, &mut || Ok(()));
        waits_as(&returned(&harness, &asked), "finishes the gate it runs");
    }
    assert!(harness.os.stops().is_empty(), "a gate was cut off");
    let old = member_jobs(&harness, STACK).pop().unwrap();
    harness
        .os
        .set(&old.name, exited(i32::from(os::LOOK_AGAIN_EXIT)));
    keep_once(&harness, &mut || Ok(()));
    assert_eq!(starts(&harness, &[LANE, "lander", STACK]), [1, 1, 2]);
    waits_as(&returned(&harness, &asked), "has not run its first look");
    let mut store = harness.store();
    assert!(
        Runs::new(&mut store)
            .ran_its_first_look(run, tracker::STACK_LANDER_SEAT, STACK, || harness
                .clock
                .now())
            .unwrap()
    );
    assert_eq!(returned(&harness, &asked), [back_as(&harness, STACK)]);
}

#[test]
fn a_restarted_lane_and_lander_with_nothing_to_do_say_they_looked() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    members_run(&harness);
    let run = open_run(
        &harness,
        Up {
            lanes: Some(1),
            ..Up::default()
        },
    )
    .id;
    keep_once(&harness, &mut || Ok(()));
    let asked = ask_to_restart(&harness, run, &[LANE, "lander"]);
    for _ in 0..2 {
        keep_once(&harness, &mut || Ok(()));
    }
    let mut store = harness.store();
    let mut setup = lane_setup(&harness, &mut store, run);
    lane::work(&mut setup, &Programs::new(), Mode::Once).unwrap();
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    setup.settings.run = None;
    lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        Mode::Once,
    )
    .unwrap();
    let mut back = [back_as(&harness, LANE), back_as(&harness, "lander")];
    let mut said = returned(&harness, &asked);
    let by_job = |returned: &Returned| format!("{returned:?}");
    back.sort_by_key(by_job);
    said.sort_by_key(by_job);
    assert_eq!(said, back);
}

fn may_restart(harness: &Harness, run: RunId) -> Vec<String> {
    let mut store = harness.store();
    let run = Runs::new(&mut store).get(run).unwrap();
    lane::members_to_restart(&mut store, &*harness.os, None, &run, &*harness.clock)
        .unwrap()
        .iter()
        .map(Member::to_string)
        .collect()
}

#[test]
fn in_the_grace_period_a_free_lane_is_restarted_only_while_a_unit_waits_to_be_finished() {
    let at_stop = WaitedAtTheStopTime::new(SignedDuration::from_hours(10));
    let (harness, run) = (&at_stop.harness, at_stop.run.id);
    assert_eq!(may_restart(harness, run), [LANE, "lane-2", "lander"]);
    ask_to_restart(harness, run, &["lane-2"]);
    for _ in 0..2 {
        keep_once(harness, &mut || Ok(()));
    }
    assert_eq!(at_stop.starts(), [1, 2], "the lane asked for is started");
    harness.clock.advance(GRACE);
    assert!(may_restart(harness, run).is_empty());

    let harness = Harness::new();
    members_run(&harness);
    let until = harness.clock.now() + SignedDuration::from_mins(5);
    let run = a_run_of_one_lane(&harness, StopTime::At(until)).id;
    harness.clock.advance(SignedDuration::from_mins(5));
    assert_eq!(
        may_restart(&harness, run),
        ["lander"],
        "a lane with nothing left to finish would not be started again"
    );
}
