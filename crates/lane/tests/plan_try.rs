#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Cx, Mode, Outcome, Programs, Said, Stop};
use machines::unit::State;
use os::Observed;
use support::{
    Harness, SessionPlan, ask, claimed_at, ended_by_the_limit, exited, outcome_of, starts_of,
    usage_path,
};
use tracker::{Tracker, Unit, UnitId};

const LANES: usize = 3;
const BETWEEN_ROUNDS: SignedDuration = SignedDuration::from_mins(4);
const USES_A_TOOL: &str = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"greeting.txt"}}]}}
"#;

fn hours(hours: i64) -> SignedDuration {
    SignedDuration::from_hours(hours)
}

fn mins(minutes: i64) -> SignedDuration {
    SignedDuration::from_mins(minutes)
}

fn add(harness: &Harness, units: usize) -> Vec<UnitId> {
    (0..units)
        .map(|n| {
            Tracker::new(&mut harness.store())
                .add(
                    &format!("greet {n}"),
                    "Make the greeting say hello, world.",
                    "unit",
                    harness.clock.now(),
                )
                .unwrap()
        })
        .collect()
}

fn one_session(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    match outcome_of(cx.session(&workspace, &ask(&unit.body))?) {
        Ok(outcome) => Ok(outcome),
        Err(Said::Done { report, .. }) => Ok(Outcome::Finished { note: report }),
        Err(other) => unreachable!("{other:?}"),
    }
}

fn lane_works_once(harness: &Harness, lane: usize) {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = format!("lane-{lane}");
    setup.settings.usage_file = Some(usage_path(harness));
    setup.settings.max_attempts = 1;
    setup.settings.max_sessions = Some(2);
    let programs = Programs::new().with("unit", one_session);
    lane::work(&mut setup, &programs, Mode::Once).unwrap();
}

fn every_lane_works_until(harness: &Harness, until: Timestamp) {
    while harness.clock.now() < until {
        for lane in 1..=LANES {
            lane_works_once(harness, lane);
        }
        harness.clock.advance(BETWEEN_ROUNDS);
    }
}

fn week_refused_until(resets_at: Timestamp) -> String {
    let reset = resets_at.as_second();
    format!(
        r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"rejected","resetsAt":{reset},"rateLimitType":"seven_day","unifiedWindows":{{"seven_day":{{"utilization":1.0,"resetsAt":{reset}}}}}}}}}
{{"type":"result","subtype":"success","is_error":true,"duration_ms":412,"num_turns":1,"result":"You've hit your limit"}}
"#
    )
}

fn refuses_the_week_until(harness: &Harness, serves_from: Timestamp) {
    let (clock, resets_at) = (harness.clock.clone(), harness.clock.now() + hours(96));
    harness.sessions_know_their_unit(move |unit, _| {
        if clock.now() < serves_from {
            ended_by_the_limit("half a draft", &week_refused_until(resets_at))
        } else {
            SessionPlan::done(&format!("hello, {unit}"))
        }
    });
}

fn launches(harness: &Harness) -> Vec<Timestamp> {
    starts_of(harness, "claude")
        .iter()
        .map(|start| start.launched_at)
        .collect()
}

fn state_of(harness: &Harness, unit: UnitId) -> State {
    Tracker::new(&mut harness.store())
        .show(unit)
        .unwrap()
        .0
        .state
}

#[test]
fn a_week_lifted_after_ten_minutes_has_every_lane_working_within_about_an_hour() {
    let harness = Harness::new();
    let units = add(&harness, LANES);
    let began = harness.clock.now();
    refuses_the_week_until(&harness, began + mins(10));
    every_lane_works_until(&harness, began + mins(75));
    for unit in units {
        assert_eq!(state_of(&harness, unit), State::Done, "{unit}");
    }
    let launched = launches(&harness);
    assert_eq!(launched.len(), LANES + 1, "one was refused: {launched:?}");
    assert!(
        launched[1] >= launched[0] + hours(1),
        "the first try came early: {launched:?}"
    );
    let usage = lane::read_usage(&usage_path(&harness));
    assert_eq!((usage.seven_day, usage.plan_try), (None, None));
}

#[test]
fn a_week_still_refused_starts_one_session_an_hour_and_costs_its_unit_nothing() {
    let harness = Harness::new();
    let units = add(&harness, LANES);
    let began = harness.clock.now();
    refuses_the_week_until(&harness, began + hours(96));
    every_lane_works_until(&harness, began + hours(4));
    let launched = launches(&harness);
    assert!((3..=4).contains(&launched.len()), "{launched:?}");
    for pair in launched.windows(2) {
        assert!(
            pair[1] >= pair[0] + hours(1) && pair[1] < pair[0] + mins(70),
            "{launched:?}"
        );
    }
    for unit in units {
        assert_eq!(state_of(&harness, unit), State::Queued, "{unit}");
        let store = harness.store();
        let sql = store.sql().unwrap();
        let attempts = u32::try_from(claimed_at(&harness, unit).len()).unwrap();
        assert_eq!(tracker::counted_attempts(sql, unit, attempts).unwrap(), 0);
        assert!(
            tracker::sessions_since_requeue(sql, unit).unwrap() <= 1,
            "only the session that met the limit first counts toward the ceiling"
        );
    }
    let pause = lane::read_usage(&usage_path(&harness))
        .pause(harness.clock.now(), 8)
        .unwrap();
    let after_the_last = pause
        .next_try
        .unwrap()
        .duration_since(*launched.last().unwrap());
    assert!(
        after_the_last >= hours(1) && after_the_last < hours(1) + mins(1),
        "{after_the_last} after {launched:?}"
    );
}

#[test]
fn a_try_that_uses_a_tool_frees_the_other_lanes_while_it_still_runs() {
    let harness = Harness::new();
    add(&harness, 1);
    let began = harness.clock.now();
    refuses_the_week_until(&harness, began + mins(10));
    lane_works_once(&harness, 1);
    harness.clock.advance(hours(1));
    let running = Observed::Running {
        pid: 7,
        memory_in_use: None,
    };
    harness.sessions_know_their_unit(move |_, _| SessionPlan {
        output: Some(String::from(USES_A_TOOL)),
        then: vec![running.clone(), running.clone(), exited(0)],
        ..SessionPlan::done("hello, world")
    });
    let freed = Arc::new(AtomicBool::new(false));
    let (seen, usage) = (freed.clone(), usage_path(&harness));
    harness.clock.on_sleep(move |now| {
        if lane::read_usage(&usage).pause(now, 8).is_none() {
            seen.store(true, Ordering::SeqCst);
        }
    });
    lane_works_once(&harness, 2);
    harness.clock.clear_on_sleep();
    assert_eq!(launches(&harness).len(), 2);
    assert!(freed.load(Ordering::SeqCst));
}

#[test]
fn a_lane_with_nothing_to_claim_gives_the_try_back_and_stays_paused() {
    let harness = Harness::new();
    let units = add(&harness, 1);
    let began = harness.clock.now();
    refuses_the_week_until(&harness, began + mins(10));
    lane_works_once(&harness, 1);
    Tracker::new(&mut harness.store())
        .drop_unit(units[0], "not wanted", harness.clock.now())
        .unwrap();
    harness.clock.advance(hours(1));
    lane_works_once(&harness, 1);
    let usage = lane::read_usage(&usage_path(&harness));
    assert_eq!(usage.plan_try, None);
    assert!(usage.pause(harness.clock.now(), 8).is_some());
    assert_eq!(launches(&harness).len(), 1);
}
