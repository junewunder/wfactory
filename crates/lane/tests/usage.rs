#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use lane::{
    Clock, Cx, Mode, Outcome, Programs, RateLimits, ReviewAsk, Reviewed, Said, Stop, Submitted,
    Verdict, Window,
};
use machines::unit::{Event, State};
use os::Observed;
use support::{
    Harness, LIMIT_TEXT_ONLY, SessionPlan, ask, captured, check, claimed_at, ended_by_the_limit,
    exited, outcome_of, outcome_of_land, prompt_of, starts_of, times_of, usage_path,
};
use tracker::{On, Tracker, Unit, UnitId};

fn five_hour(used_percent: u32, resets_at: Timestamp) -> RateLimits {
    RateLimits {
        five_hour: Some(Window {
            used_percent,
            resets_at,
            refused: false,
        }),
        seven_day: None,
    }
}

fn add(harness: &Harness, title: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add(
            title,
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap()
}

fn assert_just_after_reset(what: &str, at: Timestamp, reset: Timestamp) {
    assert!(
        at >= reset && at < reset + SignedDuration::from_mins(2),
        "{what} at {at}, the window resets at {reset}"
    );
}

struct PauseSpan {
    began: Timestamp,
    reset: Timestamp,
    resumed: Timestamp,
}

fn assert_one_pause(harness: &Harness, holder: &str, span: &PauseSpan) {
    let pauses: Vec<(String, i64, i64, Option<i64>)> = harness
        .sql()
        .prepare(
            "SELECT holder, until, started_at, ended_at FROM lane_wait WHERE waits_on = 'usage'",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(pauses.len(), 1, "one row for the whole pause: {pauses:?}");
    let (paused, until, started, ended) = &pauses[0];
    assert_eq!(paused, holder);
    assert_eq!(*until, span.reset.as_millisecond());
    let began = span.began.as_millisecond();
    let latest = (span.began + SignedDuration::from_mins(2)).as_millisecond();
    assert!(
        (began..latest).contains(started),
        "the pause starts when the wait does, at {}: {pauses:?}",
        span.began
    );
    assert!(
        ended.is_some_and(|ended| {
            ended >= span.reset.as_millisecond() && ended <= span.resumed.as_millisecond()
        }),
        "the pause ends between the reset and the work it held up: {pauses:?}"
    );
}

fn a_reading_arrives_while_the_suite_runs(harness: &Harness, usage: &Path, reset: Timestamp) {
    let (path, clock) = (usage.to_path_buf(), harness.clock.clone());
    harness.check_does("suite", move |_| {
        let now = clock.now();
        lane::take_reading(lane::Plan::Claude, &path, &five_hour(95, reset), now, now).unwrap();
        vec![
            Observed::Running {
                pid: 9,
                memory_in_use: None,
            },
            exited(0),
        ]
    });
}

fn work(
    harness: &Harness,
    usage: Option<&Path>,
    max_attempts: u32,
    program: lane::Program,
) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.usage_file = usage.map(Path::to_path_buf);
    setup.settings.max_attempts = max_attempts;
    let programs = Programs::new().with("unit", program);
    let mut settled = Vec::new();
    for _ in 0..1000 {
        settled.extend(lane::work(&mut setup, &programs, Mode::UntilEmpty).unwrap());
        if lane::nothing_on_its_way(setup.store, setup.clock.now()).unwrap() {
            return settled;
        }
    }
    panic!("the queue never emptied: {settled:?}");
}

fn session_only(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    match outcome_of(cx.session(&workspace, &ask(&unit.body))?) {
        Ok(outcome) => Ok(outcome),
        Err(Said::Done { report, .. }) => Ok(Outcome::finished(report)),
        Err(other) => unreachable!("{other:?}"),
    }
}

fn gives_up_when_lost(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    match cx.session(&workspace, &ask(&unit.body))? {
        Said::Lost { how } => Ok(Outcome::Cant { why: how }),
        Said::Done { report, .. } => Ok(Outcome::finished(report)),
        other => unreachable!("{other:?}"),
    }
}

fn reset_of(harness: &Harness) -> Timestamp {
    harness.clock.now() + SignedDuration::from_hours(2)
}

fn limit_hit_output(resets_at: Timestamp) -> String {
    let reset = resets_at.as_second();
    format!(
        r#"{{"type":"system","subtype":"init","session_id":"s"}}
{{"type":"rate_limit_event","rate_limit_info":{{"status":"rejected","resetsAt":{reset},"rateLimitType":"five_hour","overageStatus":"rejected","isUsingOverage":false,"unifiedWindows":{{"five_hour":{{"utilization":1.0,"resetsAt":{reset}}},"seven_day":{{"utilization":0.4,"resetsAt":{}}}}}}},"uuid":"u","session_id":"s"}}
{{"type":"assistant","message":{{"content":[{{"type":"text","text":"You've hit your limit · resets 3pm"}}]}},"isApiErrorMessage":true,"error":"rate_limit","session_id":"s"}}
{{"type":"result","subtype":"success","is_error":true,"duration_ms":412,"num_turns":1,"result":"You've hit your limit · resets 3pm","session_id":"s"}}
"#,
        reset + 400_000
    )
}

#[test]
fn a_reading_reported_a_hundred_times_is_logged_once_until_its_share_or_reset_changes() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let (began, reset) = (harness.clock.now(), reset_of(&harness));
    let minute = |minutes: i64| began + SignedDuration::from_mins(minutes);
    let later_reset = reset + SignedDuration::from_hours(5);
    let ((), logs) = captured(|| {
        let take = |limits: RateLimits, at: Timestamp| {
            lane::take_reading(lane::Plan::Claude, &usage, &limits, at, at).unwrap();
        };
        for minutes in 0..100 {
            take(five_hour(40, reset), minute(minutes));
        }
        take(five_hour(41, reset), minute(100));
        take(five_hour(41, later_reset), minute(101));
    });
    let logged = logs.named("usage.read");
    assert_eq!(logged.len(), 3, "{logged:?}");
    let first = &logged[0];
    assert_eq!(first["provider"], "claude");
    assert_eq!(first["window"], "five_hour");
    assert_eq!(first["used_percent"], "40");
    assert_eq!(first["resets_at"], reset.to_string());
    assert_eq!(first["read_at"], began.to_string());
    assert!(!first.contains_key("replaced_read_at"), "{first:?}");
    let moved = &logged[1];
    assert_eq!(moved["used_percent"], "41");
    assert_eq!(moved["replaced_used_percent"], "40");
    assert_eq!(
        moved["replaced_read_at"],
        minute(99).to_string(),
        "the change says how long the share it replaced had stood"
    );
    assert_eq!(logged[2]["resets_at"], later_reset.to_string());
}

#[test]
fn a_reading_under_the_share_left_pauses_the_claim_until_the_reset() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let began = harness.clock.now();
    let reset = reset_of(&harness);
    lane::take_reading(
        lane::Plan::Claude,
        &usage,
        &five_hour(93, reset),
        began,
        began,
    )
    .unwrap();
    let unit = add(&harness, "greet");
    harness.plan(SessionPlan::done("hello, world"));
    let (settled, logs) = captured(|| work(&harness, Some(&usage), 3, session_only));
    assert_eq!(settled.len(), 1);
    let claimed = claimed_at(&harness, unit);
    assert_eq!(claimed.len(), 1);
    assert_just_after_reset("claimed", claimed[0], reset);
    let paused = logs.named("lane.paused_for_usage");
    assert_eq!(
        paused.len(),
        1,
        "logged once for the whole pause: {paused:?}"
    );
    assert_eq!(paused[0]["until"], reset.to_string());
    assert_eq!(logs.named("lane.resumed_after_usage").len(), 1);
    let span = PauseSpan {
        began,
        reset,
        resumed: claimed[0],
    };
    assert_one_pause(&harness, "lane", &span);
}

fn check_review_and_land(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let candidate = match outcome_of(cx.session(&workspace, &ask(&unit.body))?) {
        Ok(outcome) => return Ok(outcome),
        Err(Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    let checked = match cx.check(&workspace, &candidate, &[check("suite", "suite")])? {
        Verdict::Pass(checked) => checked,
        other => unreachable!("{other:?}"),
    };
    let review = ReviewAsk {
        prompt: String::from("Review the greeting change against its unit."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    };
    match cx.review(&workspace, &candidate, &review)? {
        Reviewed::Pass { .. } => Ok(outcome_of_land(cx.land(&workspace, checked, &[])?)),
        other => unreachable!("{other:?}"),
    }
}

#[test]
fn a_pause_before_a_units_review_keeps_its_claim_its_candidate_and_its_gate_pass() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let reset = reset_of(&harness);
    a_reading_arrives_while_the_suite_runs(&harness, &usage, reset);
    let unit = add(&harness, "greet");
    for _attempt_even_one_too_many in 0..2 {
        harness.plan(SessionPlan::done("hello, world"));
        harness.plan_review(SessionPlan::says(Submitted::Pass, "the greeting is right"));
    }
    work(&harness, Some(&usage), 3, check_review_and_land);
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(found.state, State::Done);
    let suites = starts_of(&harness, "suite");
    assert_eq!(
        (claimed_at(&harness, unit).len(), suites.len()),
        (1, 1),
        "the claims of the unit and the starts of its check"
    );
    assert_eq!(found.attempt, 1);
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 2, "a session and its review: {sessions:?}");
    assert!(sessions[0].launched_at < reset && suites[0].launched_at < reset);
    let review = &sessions[1];
    assert_just_after_reset("reviewed", review.launched_at, reset);
    let made: String = harness
        .sql()
        .query_row(
            "SELECT json_extract(result, '$.commit') FROM effect WHERE unit = ?1 AND kind = 'session'",
            [unit.0],
            |row| row.get(0),
        )
        .unwrap();
    let prompt = prompt_of(review);
    assert!(prompt.contains(&format!("Commit {made}")), "{prompt}");
    let suite_ended: i64 = harness
        .sql()
        .query_row(
            "SELECT ended_at FROM effect WHERE unit = ?1 AND kind = 'check'",
            [unit.0],
            |row| row.get(0),
        )
        .unwrap();
    let span = PauseSpan {
        began: Timestamp::from_millisecond(suite_ended).unwrap(),
        reset,
        resumed: review.launched_at,
    };
    assert_one_pause(&harness, "lane", &span);
}

#[test]
fn a_fresher_reading_from_another_process_ends_the_pause_early() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let started = harness.clock.now();
    let reset = reset_of(&harness);
    lane::take_reading(
        lane::Plan::Claude,
        &usage,
        &five_hour(95, reset),
        started,
        started,
    )
    .unwrap();
    let unit = add(&harness, "greet");
    harness.plan(SessionPlan::done("hello, world"));
    let (path, clock) = (usage.clone(), harness.clock.clone());
    harness.clock.on_sleep(move |now| {
        if now >= started + SignedDuration::from_mins(3) {
            lane::take_reading(
                lane::Plan::Claude,
                &path,
                &five_hour(30, reset),
                clock.now(),
                clock.now(),
            )
            .unwrap();
        }
    });
    work(&harness, Some(&usage), 3, session_only);
    harness.clock.clear_on_sleep();
    let claimed = claimed_at(&harness, unit);
    assert!(
        claimed[0] < started + SignedDuration::from_mins(5),
        "claimed at {}: the fresher reading came at {}",
        claimed[0],
        started + SignedDuration::from_mins(3)
    );
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(found.state, State::Done);
}

#[test]
fn a_session_the_limit_ended_is_lost_with_its_work_on_the_branch_and_does_not_count() {
    let harness = Harness::new();
    let unit = add(&harness, "draft");
    harness.plan(ended_by_the_limit("half a draft", LIMIT_TEXT_ONLY));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_attempts = 1;
    let settled = lane::work(
        &mut setup,
        &Programs::new().with("unit", gives_up_when_lost),
        Mode::Once,
    )
    .unwrap();
    drop(store);
    assert!(
        matches!(&settled[0].ended, Err(Stop::CalledOff { why }) if why.starts_with(lane::USAGE_LIMIT_ENDED)),
        "{:?}",
        settled[0].ended
    );
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(
        (found.state, found.attempt),
        (State::Queued, 1),
        "on its last attempt, and its program would have given up"
    );
    let store = harness.store();
    assert_eq!(
        tracker::counted_attempts(store.sql().unwrap(), unit, 1).unwrap(),
        0
    );
    let why = tracker::not_counted(store.sql().unwrap(), unit, 1)
        .unwrap()
        .unwrap();
    assert!(why.contains("You've hit your limit"), "{why}");
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:draft.txt", harness.branch(1))]
        ),
        "half a draft",
        "the session's work is on the unit's branch"
    );
    let result: String = harness
        .sql()
        .query_row(
            "SELECT result FROM effect WHERE unit = ?1 AND kind = 'session'",
            [unit.0],
            |row| row.get(0),
        )
        .unwrap();
    let record: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(record["said"], "lost");
    assert!(
        record["how"]
            .as_str()
            .unwrap()
            .starts_with(lane::USAGE_LIMIT_ENDED),
        "{record}"
    );
}

fn session_then_review(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let candidate = match outcome_of(cx.session(&workspace, &ask(&unit.body))?) {
        Ok(outcome) => return Ok(outcome),
        Err(Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    let review = ReviewAsk {
        prompt: String::from("Review the greeting change against its unit."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    };
    Ok(match cx.review(&workspace, &candidate, &review)? {
        Reviewed::Pass { report } => Outcome::finished(report),
        Reviewed::Fix { findings } => Outcome::Cant { why: findings },
        Reviewed::AnotherApproach { why } | Reviewed::NoVerdict { why } => Outcome::Cant { why },
    })
}

fn result_of(harness: &Harness, unit: UnitId, attempt: u32, kind: &str) -> serde_json::Value {
    let result: String = harness
        .sql()
        .query_row(
            "SELECT result FROM effect WHERE unit = ?1 AND attempt = ?2 AND kind = ?3",
            rusqlite::params![unit.0, attempt, kind],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&result).unwrap()
}

#[test]
fn a_reviewer_the_limit_ended_costs_no_attempt_and_the_next_one_starts_from_its_candidate() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let reset = reset_of(&harness);
    let unit = add(&harness, "greet");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan {
        output: Some(limit_hit_output(reset)),
        ..SessionPlan::ends(vec![exited(1)])
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.usage_file = Some(usage.clone());
    setup.settings.max_attempts = 1;
    let settled = lane::work(
        &mut setup,
        &Programs::new().with("unit", session_then_review),
        Mode::Once,
    )
    .unwrap();
    drop(store);
    assert!(
        matches!(&settled[0].ended, Err(Stop::CalledOff { why }) if why.starts_with(lane::USAGE_LIMIT_ENDED)),
        "{:?}",
        settled[0].ended
    );
    let reviewed: Reviewed =
        serde_json::from_value(result_of(&harness, unit, 1, "review")).unwrap();
    let Reviewed::NoVerdict { why } = reviewed else {
        panic!("{reviewed:?}");
    };
    assert!(
        why.starts_with(lane::USAGE_LIMIT_ENDED) && why.contains("You've hit your limit"),
        "{why}"
    );
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!((found.state, found.attempt), (State::Queued, 1));
    assert_eq!(
        tracker::counted_attempts(harness.store().sql().unwrap(), unit, 1).unwrap(),
        0
    );
    let said = result_of(&harness, unit, 1, "session");
    let candidate = said["commit"].as_str().unwrap();
    assert_eq!(
        support::git(&harness.root, &["rev-parse", &harness.branch(1)]),
        candidate,
        "the reviewed commit is on the unit's branch"
    );
    harness.plan(SessionPlan::says(lane::Submitted::Done, "already right"));
    harness.plan(SessionPlan::says(lane::Submitted::Pass, "right"));
    work(&harness, Some(&usage), 1, session_then_review);
    assert_eq!(
        result_of(&harness, unit, 2, "workspace")["head"],
        candidate,
        "the next attempt's work tree starts from the reviewed commit"
    );
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!((found.state, found.attempt), (State::Done, 2));
    let claimed = claimed_at(&harness, unit);
    assert_eq!(claimed.len(), 2, "{claimed:?}");
    assert!(
        claimed[1] >= reset && claimed[1] < reset + SignedDuration::from_mins(2),
        "claimed again at {}, the window resets at {reset}",
        claimed[1]
    );
}

#[test]
fn three_sessions_the_limit_ended_within_a_second_do_not_make_a_unit_stuck() {
    let harness = Harness::new();
    let unit = add(&harness, "draft");
    for n in 1..=3 {
        harness.plan(ended_by_the_limit(&format!("draft {n}"), LIMIT_TEXT_ONLY));
    }
    harness.plan(SessionPlan::done("hello, world"));
    let settled = work(&harness, None, 3, session_only);
    assert_eq!(settled.len(), 4, "{settled:?}");
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!((found.state, found.attempt), (State::Done, 4));
    let store = harness.store();
    assert_eq!(
        tracker::counted_attempts(store.sql().unwrap(), unit, 4).unwrap(),
        1
    );
}

fn work_up_to(harness: &Harness, ceiling: u32, program: lane::Program) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_sessions = Some(ceiling);
    lane::work(
        &mut setup,
        &Programs::new().with("unit", program),
        Mode::UntilEmpty,
    )
    .unwrap()
}

fn why_stuck(harness: &Harness, unit: UnitId) -> String {
    let stuck = tracker::stuck_units(harness.store().sql().unwrap()).unwrap();
    stuck
        .into_iter()
        .find(|stuck| stuck.unit == unit)
        .unwrap()
        .why
}

fn plan_limit_endings(harness: &Harness, sessions: u32) {
    for n in 0..sessions {
        harness.plan(ended_by_the_limit(&format!("draft {n}"), LIMIT_TEXT_ONLY));
    }
}

fn session_and_review(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask(&unit.body))? else {
        unreachable!("the session is planned to end done")
    };
    let review = lane::ReviewAsk {
        prompt: String::from("Review it."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    };
    match cx.review(&workspace, &candidate, &review)? {
        lane::Reviewed::Pass { report } => Ok(Outcome::finished(report)),
        other => unreachable!("{other:?}"),
    }
}

#[test]
fn sessions_the_limit_keeps_ending_make_a_unit_stuck_at_the_ceiling_and_a_requeue_allows_as_many_again()
 {
    let harness = Harness::new();
    let unit = add(&harness, "draft");
    for (round, attempt) in [(1, 5), (2, 10)] {
        plan_limit_endings(&harness, 4);
        let settled = work_up_to(&harness, 4, session_only);
        assert_eq!(settled.len(), 5, "round {round}: {settled:?}");
        assert_eq!(settled[4].outcome_name(), "sessions_used_up");
        assert_eq!(harness.os.starts().len(), 4 * round, "round {round}");
        let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
        assert_eq!((found.state, found.attempt), (State::Stuck, attempt));
        assert_eq!(
            why_stuck(&harness, unit),
            "the unit has used 4 sessions and reviews since it was added or last requeued, and its factory allows 4: split the issue into smaller ones, or requeue the unit to allow 4 more"
        );
        Tracker::new(&mut harness.store())
            .requeue(unit, "try again", harness.clock.now())
            .unwrap();
    }
}

#[test]
fn a_unit_requeued_with_its_attempts_used_up_still_goes_stuck_at_the_session_ceiling() {
    let harness = Harness::new();
    let unit = add(&harness, "draft");
    for _ in 1..=3 {
        harness.plan(SessionPlan::ends(vec![exited(1)]));
    }
    assert_eq!(work(&harness, None, 3, session_only).len(), 3);
    Tracker::new(&mut harness.store())
        .requeue(unit, "try again", harness.clock.now())
        .unwrap();
    plan_limit_endings(&harness, 4);
    let settled = work_up_to(&harness, 4, session_only);
    assert_eq!(settled.len(), 5, "{settled:?}");
    assert_eq!(settled[4].outcome_name(), "sessions_used_up");
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!((found.state, found.attempt), (State::Stuck, 8));
}

#[test]
fn a_review_counts_and_an_attempt_at_the_ceiling_replays_what_its_journal_holds() {
    let harness = Harness::new();
    let claim = harness.claim("greet");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::says(lane::Submitted::Pass, "reads well"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_sessions = Some(2);
    for _ in 0..2 {
        let mut cx = Cx::new(&mut setup, &claim);
        assert_eq!(
            session_and_review(&mut cx, &claim.unit).unwrap(),
            Outcome::finished("reads well")
        );
        assert_eq!(harness.os.starts().len(), 2);
    }
    let mut cx = Cx::new(&mut setup, &claim);
    session_and_review(&mut cx, &claim.unit).unwrap();
    let workspace = cx.workspace().unwrap();
    assert!(matches!(
        cx.session(&workspace, &ask("once more")),
        Err(Stop::SessionsUsedUp(lane::SessionsUsedUp {
            started: 2,
            ceiling: 2
        }))
    ));
    assert_eq!(harness.os.starts().len(), 2);
}

fn finishes_whatever_its_session_says(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    for _ in 0..2 {
        let _ = cx.session(&workspace, &ask(&unit.body));
    }
    Ok(Outcome::finished("no matter"))
}

#[test]
fn a_program_that_ignores_the_ceiling_still_leaves_its_unit_stuck() {
    let harness = Harness::new();
    let unit = add(&harness, "greet");
    harness.plan(SessionPlan::done("hello, world"));
    work_up_to(&harness, 1, finishes_whatever_its_session_says);
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(found.state, State::Stuck);
}

#[test]
fn a_landing_at_the_ceiling_makes_its_unit_stuck_rather_than_put_back_again() {
    type Bounds = fn(&mut lane::Settings);
    let bounds: [(Bounds, &str, &str); 2] = [
        (|to| to.max_sessions = Some(2), "sessions_used_up", "2"),
        (
            |to| {
                to.max_tokens = Some(lane::MaxTokens {
                    tokens: 100,
                    cached_input: lane::CachedInput::LeftOut,
                });
            },
            "tokens_used_up",
            "100",
        ),
    ];
    for (bound, outcome, more) in bounds {
        a_landing_ends_with_its_unit_stuck(bound, outcome, more);
    }
}

fn a_landing_ends_with_its_unit_stuck(bound: fn(&mut lane::Settings), outcome: &str, more: &str) {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let used = r#"{"type":"result","subtype":"success","usage":{"input_tokens":60,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":40}}"#;
    let done = SessionPlan {
        output: Some(String::from(used)),
        ..SessionPlan::done("hello, world")
    };
    let unit = handed_off_after(&harness, done);
    plan_limit_endings(&harness, 1);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    bound(&mut setup.settings);
    let mut land_once = || {
        lane::land_queue(
            &mut setup,
            |desk, entries| {
                entries
                    .iter()
                    .map(|entry| {
                        desk.land(entry, |cx| {
                            looks_then_refuses(cx)?;
                            looks_then_refuses(cx).map(Err)
                        })
                    })
                    .collect()
            },
            &lane::LanderOf::Branch,
            Mode::Once,
        )
        .unwrap()
    };
    let settled = land_once();
    assert_eq!(settled[0].outcome_name(), outcome, "{settled:?}");
    drop(store);
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(found.state, State::Stuck);
    let why = why_stuck(&harness, unit);
    assert!(
        why.contains(&format!("requeue the unit to allow {more} more")),
        "{why}"
    );
}

#[test]
fn three_real_failures_still_make_a_unit_stuck() {
    let harness = Harness::new();
    let unit = add(&harness, "draft");
    for n in 1..=3 {
        harness.plan(SessionPlan {
            writes: vec![(String::from("draft.txt"), format!("draft {n}"))],
            ..SessionPlan::ends(vec![exited(1)])
        });
    }
    let settled = work(&harness, None, 3, session_only);
    assert_eq!(settled.len(), 3, "{settled:?}");
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!((found.state, found.attempt), (State::Stuck, 3));
    let store = harness.store();
    assert_eq!(
        tracker::counted_attempts(store.sql().unwrap(), unit, 3).unwrap(),
        3
    );
}

#[test]
fn a_session_the_plan_refused_pauses_the_next_claim_until_its_window_resets() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let reset = reset_of(&harness);
    let unit = add(&harness, "draft");
    harness.plan(ended_by_the_limit("half a draft", &limit_hit_output(reset)));
    harness.plan(SessionPlan::done("hello, world"));
    work(&harness, Some(&usage), 3, session_only);
    let claimed = claimed_at(&harness, unit);
    assert_eq!(claimed.len(), 2, "{claimed:?}");
    assert!(
        claimed[1] >= reset && claimed[1] < reset + SignedDuration::from_mins(2),
        "claimed again at {}, the window resets at {reset}",
        claimed[1]
    );
    let kept = lane::read_usage(&usage);
    let five_hour = kept.five_hour.unwrap().window;
    assert_eq!((five_hour.used_percent, five_hour.refused), (100, true));
    assert_eq!(kept.seven_day.unwrap().window.used_percent, 40);
    assert!(kept.limit_hit.is_some());
}

#[test]
fn a_session_refused_two_minutes_before_the_reset_it_reports_is_followed_by_one_at_that_reset() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let reset = harness.clock.now() + SignedDuration::from_mins(2);
    let unit = add(&harness, "draft");
    harness.plan(ended_by_the_limit("half a draft", &limit_hit_output(reset)));
    harness.plan(SessionPlan::done("hello, world"));
    work(&harness, Some(&usage), 3, session_only);
    let launched = sessions_launched_at(&harness, unit);
    assert_eq!(launched.len(), 2, "{launched:?}");
    assert!(
        launched[1] >= Timestamp::from_second(reset.as_second()).unwrap()
            && launched[1] <= reset + SignedDuration::from_secs(70),
        "launched again at {}, the window resets at {reset}",
        launched[1]
    );
}

#[test]
fn a_provider_that_still_refuses_after_the_reset_starts_a_session_only_every_limit_wait() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let reset = harness.clock.now() + SignedDuration::from_mins(2);
    let unit = add(&harness, "draft");
    let clock = harness.clock.clone();
    let serves_from = reset + SignedDuration::from_mins(45);
    harness.sessions_know_their_unit(move |_, _| match clock.now() {
        now if now >= serves_from => SessionPlan::done("hello, world"),
        now => ended_by_the_limit(
            "half a draft",
            &limit_hit_output(reset.max(now + SignedDuration::from_mins(1))),
        ),
    });
    work(&harness, Some(&usage), 3, session_only);
    let launched = sessions_launched_at(&harness, unit);
    assert_eq!(launched.len(), 4, "{launched:?}");
    for pair in launched[1..].windows(2) {
        assert!(
            pair[1].duration_since(pair[0]) >= lane::LIMIT_WAIT,
            "{launched:?}"
        );
    }
}

#[test]
fn a_limit_that_no_reading_explains_holds_claims_for_the_limit_wait() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let unit = add(&harness, "draft");
    harness.plan(ended_by_the_limit("half a draft", LIMIT_TEXT_ONLY));
    harness.plan(SessionPlan::done("hello, world"));
    work(&harness, Some(&usage), 3, session_only);
    let claimed = claimed_at(&harness, unit);
    assert_eq!(claimed.len(), 2, "{claimed:?}");
    let waited = claimed[1].duration_since(claimed[0]);
    assert!(
        waited >= lane::LIMIT_WAIT && waited < lane::LIMIT_WAIT + SignedDuration::from_mins(2),
        "claimed again after {waited:#}"
    );
}

#[test]
fn a_paused_lane_with_nothing_queued_comes_back_at_once_so_its_caller_runs_the_rest() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let started = harness.clock.now();
    lane::take_reading(
        lane::Plan::Claude,
        &usage,
        &five_hour(99, reset_of(&harness)),
        started,
        started,
    )
    .unwrap();
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.usage_file = Some(usage);
    for mode in [Mode::Once, Mode::UntilEmpty] {
        let settled = lane::work(&mut setup, &Programs::new(), mode).unwrap();
        assert!(settled.is_empty());
    }
    assert!(
        harness.clock.now() <= started + SignedDuration::from_mins(2),
        "each call waited at most a minute, not until the reset: {}",
        harness.clock.now()
    );
}

const MERGED: &str = "merged";
const WAITS: &str = "waits, then finishes";
const WAITS_THEN_ASKS: &str = "waits, then runs a session";
const WAITS_THEN_CHECKS_AND_ASKS: &str = "waits, then runs a command and a session";

fn always_merged(_: &str) -> Result<Option<String>, String> {
    Ok(Some(String::from("merged as abc")))
}

fn waits_by_title(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let waits = [WAITS, WAITS_THEN_ASKS, WAITS_THEN_CHECKS_AND_ASKS];
    if waits.contains(&unit.title.as_str()) {
        cx.wait_on(lane::Wait::on([On::Probe {
            name: String::from(MERGED),
            arg: String::from("1"),
        }]))?;
    }
    if unit.title == WAITS_THEN_CHECKS_AND_ASKS {
        let workspace = cx.workspace()?;
        cx.run(
            &workspace,
            lane::Run {
                name: String::from("suite"),
                command: vec![String::from("suite")],
                time_limit: SignedDuration::from_mins(5),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
            },
        )?;
    }
    if unit.title == WAITS {
        return Ok(Outcome::finished("merged"));
    }
    session_only(cx, unit)
}

struct PausedWhileAUnitWaited {
    harness: Harness,
    waited: UnitId,
    queued: UnitId,
    reset: Timestamp,
}

fn paused_while_a_unit_waited(title: &str) -> PausedWhileAUnitWaited {
    let harness = Harness::new();
    let waited = add(&harness, title);
    let settled = work_with_the_probe(&harness, Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    let queued = add(&harness, "queued");
    let (now, reset) = (harness.clock.now(), reset_of(&harness));
    lane::take_reading(
        lane::Plan::Claude,
        &usage_path(&harness),
        &five_hour(95, reset),
        now,
        now,
    )
    .unwrap();
    PausedWhileAUnitWaited {
        harness,
        waited,
        queued,
        reset,
    }
}

fn work_with_the_probe(harness: &Harness, mode: Mode) -> Vec<lane::Settled> {
    let probes = [tracker::Probe::new(
        MERGED,
        SignedDuration::from_mins(1),
        always_merged,
    )];
    let clock = harness.clock.clone();
    let run_probes =
        |store: &mut store::Store| support::ask_probes(store, &probes, &|| clock.now());
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.usage_file = Some(usage_path(harness));
    setup.settings.probes = vec![String::from(MERGED)];
    setup.between_polls = Some(&run_probes);
    let programs = Programs::new().with("unit", waits_by_title);
    if mode == Mode::Once {
        return lane::work(&mut setup, &programs, mode).unwrap();
    }
    let mut settled = Vec::new();
    for _ in 0..1000 {
        settled.extend(lane::work(&mut setup, &programs, mode).unwrap());
        if lane::nothing_on_its_way(setup.store, setup.clock.now()).unwrap() {
            return settled;
        }
    }
    panic!("the queue never emptied: {settled:?}");
}

fn done_at(harness: &Harness, unit: UnitId) -> Timestamp {
    let (found, transitions) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!((found.state, found.attempt), (State::Done, 1));
    transitions.last().unwrap().at
}

fn sessions_launched_at(harness: &Harness, unit: UnitId) -> Vec<Timestamp> {
    harness
        .sql()
        .prepare(
            "SELECT job.launched_at FROM effect JOIN job
             ON job.tag = 't' || effect.unit || '.a' || effect.attempt || '.s' || effect.seq
             WHERE effect.unit = ?1 AND effect.kind = 'session' ORDER BY job.id",
        )
        .unwrap()
        .query_map([unit.0], |row| row.get::<_, i64>(0))
        .unwrap()
        .map(|at| Timestamp::from_millisecond(at.unwrap()).unwrap())
        .collect()
}

fn the_one_pause(harness: &Harness) -> (Timestamp, Timestamp) {
    let pauses: Vec<(i64, i64)> = harness
        .sql()
        .prepare("SELECT started_at, ended_at FROM lane_wait WHERE waits_on = 'usage'")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(pauses.len(), 1, "one row for the whole pause: {pauses:?}");
    let told = tracker::news(
        &harness.sql(),
        tracker::Cursor::START,
        harness.clock.now() + SignedDuration::from_mins(1),
        lane::USAGE_LIMIT_ENDED,
    )
    .unwrap();
    assert_eq!(
        told.items
            .iter()
            .filter(|item| item.kind == tracker::NewsKind::UsagePause)
            .count(),
        1,
        "one news item for the whole pause: {:?}",
        told.items
    );
    (
        Timestamp::from_millisecond(pauses[0].0).unwrap(),
        Timestamp::from_millisecond(pauses[0].1).unwrap(),
    )
}

#[test]
fn a_paused_lane_finishes_a_unit_whose_wait_ended_and_claims_nothing_until_the_reset() {
    let PausedWhileAUnitWaited {
        harness,
        waited,
        queued,
        reset,
    } = paused_while_a_unit_waited(WAITS);
    let paused_at = harness.clock.now();
    harness.plan(SessionPlan::done("hello, world"));
    work_with_the_probe(&harness, Mode::UntilEmpty);
    let finished = done_at(&harness, waited);
    assert!(
        finished < paused_at + SignedDuration::from_mins(5),
        "finished at {finished}, the window resets at {reset}"
    );
    let claimed = claimed_at(&harness, queued);
    assert_eq!(claimed.len(), 1, "{claimed:?}");
    assert!(
        claimed[0] >= reset,
        "the queued unit was claimed at {}, before the window reset at {reset}",
        claimed[0]
    );
    let (started, ended) = the_one_pause(&harness);
    assert!(
        started < finished && ended >= reset,
        "the pause ran from {started} to {ended}, over the unit finished at {finished}"
    );
}

#[test]
fn a_unit_resumed_in_a_pause_starts_its_session_only_after_the_reset_on_the_same_attempt() {
    let PausedWhileAUnitWaited {
        harness,
        waited,
        queued,
        reset,
    } = paused_while_a_unit_waited(WAITS_THEN_ASKS);
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::done("hello, world"));
    let (_, logs) = captured(|| work_with_the_probe(&harness, Mode::UntilEmpty));
    done_at(&harness, waited);
    let launched = sessions_launched_at(&harness, waited);
    assert_eq!(launched.len(), 1, "{launched:?}");
    assert!(
        launched[0] >= reset,
        "launched at {}, the window resets at {reset}",
        launched[0]
    );
    assert!(claimed_at(&harness, queued)[0] >= reset);
    assert_eq!(logs.named("lane.paused_for_usage").len(), 1);
    the_one_pause(&harness);
}

#[test]
fn a_pause_that_ends_while_a_resumed_unit_works_is_over_before_its_next_session_starts() {
    let PausedWhileAUnitWaited {
        harness,
        waited,
        reset,
        ..
    } = paused_while_a_unit_waited(WAITS_THEN_CHECKS_AND_ASKS);
    let (path, clock) = (usage_path(&harness), harness.clock.clone());
    harness.check_does("suite", move |_| {
        lane::take_reading(
            lane::Plan::Claude,
            &path,
            &five_hour(30, reset),
            clock.now(),
            clock.now(),
        )
        .unwrap();
        vec![exited(0)]
    });
    harness.plan(SessionPlan {
        then: vec![
            os::Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(0),
        ],
        ..SessionPlan::done("hello, world")
    });
    harness.plan(SessionPlan::done("hello, world"));
    work_with_the_probe(&harness, Mode::UntilEmpty);
    let finished = done_at(&harness, waited);
    let launched = sessions_launched_at(&harness, waited);
    let (_, ended) = the_one_pause(&harness);
    assert!(
        launched[0] < finished && ended <= launched[0],
        "the pause ended at {ended}, the session ran from {} to {finished}",
        launched[0]
    );
}

fn handed_off(harness: &Harness) -> UnitId {
    harness.check_ends("suite", vec![exited(0)]);
    handed_off_after(harness, SessionPlan::done("hello, world"))
}

fn handed_off_after(harness: &Harness, plan: SessionPlan) -> UnitId {
    let unit = add(harness, "greet");
    harness.plan(plan);
    let mut store = harness.store();
    let settled = lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("unit", support::fix_and_hand_off),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    unit
}

fn looks_then_refuses(cx: &mut Cx<'_>) -> Result<lane::Refusal, Stop> {
    let workspace = cx.workspace_to_land()?;
    let said = cx.session(&workspace, &ask("Look the work over before it lands."))?;
    Ok(lane::Refusal::Conflict {
        onto: format!("{said:?}"),
    })
}

fn looking_lander(desk: &mut lane::Desk<'_, '_>, entries: &[lane::Entry]) -> Vec<lane::Landing> {
    entries
        .iter()
        .map(|entry| desk.land(entry, |cx| looks_then_refuses(cx).map(Err)))
        .collect()
}

fn land(harness: &Harness, usage: &Path, mode: Mode) -> Vec<lane::LanderSettled> {
    land_by(looking_lander, harness, usage, mode)
}

fn land_by(
    lander: lane::Lander,
    harness: &Harness,
    usage: &Path,
    mode: Mode,
) -> Vec<lane::LanderSettled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    setup.settings.usage_file = Some(usage.to_path_buf());
    lane::land_queue(&mut setup, lander, &lane::LanderOf::Branch, mode).unwrap()
}

fn assert_put_back_with_nothing_counted(
    harness: &Harness,
    unit: UnitId,
    settled: &[lane::LanderSettled],
) {
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert!(settled[0].wrote.is_ok(), "{settled:?}");
    assert_eq!(settled[0].outcome_name(), "put_back", "{settled:?}");
    assert!(
        settled[0].note().contains("You've hit your limit"),
        "{}",
        settled[0].note()
    );
    let (kept, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!((kept.state, kept.refusals), (State::ReadyToLand, 0));
    let candidate = Tracker::new(&mut harness.store())
        .candidates(unit)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!((candidate.put_backs, candidate.refusal), (0, None));
}

#[test]
fn a_lander_session_the_limit_ended_leaves_the_refusal_count_alone() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let unit = handed_off(&harness);
    harness.plan(ended_by_the_limit("half a look", LIMIT_TEXT_ONLY));
    let settled = land(&harness, &usage, Mode::Once);
    assert_put_back_with_nothing_counted(&harness, unit, &settled);
}

#[test]
fn a_lander_paused_by_a_limit_its_session_hit_leaves_the_candidate_waiting() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let unit = handed_off(&harness);
    harness.plan(ended_by_the_limit("half a look", LIMIT_TEXT_ONLY));
    land(&harness, &usage, Mode::Once);
    let (settled, logs) = captured(|| land(&harness, &usage, Mode::UntilEmpty));
    assert!(settled.is_empty(), "{settled:?}");
    let paused = logs.named("lane.paused_for_usage");
    assert_eq!(paused.len(), 1, "{paused:?}");
    assert_eq!(paused[0]["holder"], lane::LANDER_HOLDER);
    let open = tracker::open_lane_waits(harness.store().sql().unwrap()).unwrap();
    assert_eq!(
        open.len(),
        1,
        "status reads the lander's pause from the state: {open:?}"
    );
    assert_eq!(
        (open[0].holder.as_str(), open[0].waits_on),
        (lane::LANDER_HOLDER, tracker::WaitsOn::Usage)
    );
    assert_eq!(
        open[0].until.map(|until| until.to_string()),
        Some(paused[0]["until"].clone())
    );
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    lane::end_waits_left_open(&mut setup).unwrap();
    assert!(
        tracker::open_lane_waits(setup.store.sql().unwrap())
            .unwrap()
            .is_empty(),
        "a lander that stops ends its pause"
    );
    assert_eq!(
        Tracker::new(&mut harness.store())
            .show(unit)
            .unwrap()
            .0
            .state,
        State::ReadyToLand
    );
}

#[test]
fn a_lander_under_the_share_left_takes_nothing_until_the_reset() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let unit = handed_off(&harness);
    let now = harness.clock.now();
    lane::take_reading(
        lane::Plan::Claude,
        &usage,
        &five_hour(93, reset_of(&harness)),
        now,
        now,
    )
    .unwrap();
    let settled = land(&harness, &usage, Mode::Once);
    assert!(settled.is_empty(), "{settled:?}");
    assert_eq!(
        Tracker::new(&mut harness.store())
            .show(unit)
            .unwrap()
            .0
            .state,
        State::ReadyToLand
    );
}

#[test]
fn a_lander_with_work_tries_a_plan_that_refused_sessions_an_hour_ago() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    handed_off(&harness);
    let refused_at = harness.clock.now();
    let week = Window {
        used_percent: 100,
        resets_at: refused_at + SignedDuration::from_hours(96),
        refused: true,
    };
    let limits = RateLimits {
        five_hour: None,
        seven_day: Some(week),
    };
    lane::take_reading(lane::Plan::Claude, &usage, &limits, refused_at, refused_at).unwrap();
    let sessions = starts_of(&harness, "claude").len();
    assert!(land(&harness, &usage, Mode::Once).is_empty());
    harness.clock.advance(lane::PLAN_TRY_EVERY);
    harness.plan(SessionPlan::says(Submitted::Done, "looked"));
    assert_eq!(land(&harness, &usage, Mode::Once).len(), 1);
    assert_eq!(starts_of(&harness, "claude").len(), sessions + 1);
    assert_eq!(lane::read_usage(&usage).pause(harness.clock.now(), 8), None);
}

#[test]
fn a_lander_paused_while_it_lands_finishes_that_landing_and_takes_the_next_after_the_reset() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let first = handed_off_after(&harness, support::fixes_and_writes("a.txt"));
    let second = handed_off_after(&harness, support::fixes_and_writes("b.txt"));
    let reset = reset_of(&harness);
    a_reading_arrives_while_the_suite_runs(&harness, &usage, reset);
    let mut settled = Vec::new();
    for _ in 0..1000 {
        settled.extend(land_by(lane::serial, &harness, &usage, Mode::UntilEmpty));
        if lane::nothing_to_land(&harness.store()).unwrap() {
            break;
        }
    }
    let ended: Vec<_> = settled
        .iter()
        .map(|settled| (settled.unit, settled.outcome_name()))
        .collect();
    assert_eq!(ended, [(first, "landed"), (second, "landed")]);
    for unit in [first, second] {
        assert_eq!(times_of(&harness, unit, Event::Take).len(), 1);
        assert_eq!(claimed_at(&harness, unit).len(), 1);
    }
    let landed = times_of(&harness, first, Event::Land)[0];
    assert!(
        landed < reset,
        "the landing it had taken ended at {landed}, the window resets at {reset}"
    );
    let taken = times_of(&harness, second, Event::Take)[0];
    assert_just_after_reset("taken", taken, reset);
    let span = PauseSpan {
        began: landed,
        reset,
        resumed: taken,
    };
    assert_one_pause(&harness, lane::LANDER_HOLDER, &span);
}

#[test]
fn a_mixed_lane_launches_the_available_worker_then_waits_with_the_claim_for_the_other() {
    use lane::{Plan, WorkerChoice};
    for limited in [Plan::Claude, Plan::Codex] {
        let harness = Harness::new();
        let file = usage_path(&harness);
        let now = harness.clock.now();
        let reset = now + SignedDuration::from_mins(4);
        lane::take_reading(
            limited,
            &limited.file(&file),
            &five_hour(99, reset),
            now,
            now,
        )
        .unwrap();
        let claim = harness.claim("mixed");
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.usage_file = Some(file);
        setup.settings.tools_command = Some(vec!["wf".into(), "mcp".into()]);
        setup.settings.lease_ttl = SignedDuration::from_secs(30);
        for name in ["one", "two"] {
            setup
                .named_workers
                .insert(name.into(), std::sync::Arc::new(lane::Codex::new("test")));
        }
        assert!(lane::usage_pause(&setup, now).unwrap().is_none());
        let mut cx = Cx::new(&mut setup, &claim);
        let tree = cx.workspace().unwrap();
        for paused in [false, true] {
            let mut request = ask("implement");
            if (limited == Plan::Codex) == paused {
                request.worker = Some(WorkerChoice::named("two"));
            }
            harness.plan(SessionPlan::done(if paused { "second" } else { "first" }));
            assert!(matches!(
                cx.session(&tree, &request).unwrap(),
                Said::Done { .. }
            ));
            assert_eq!(harness.clock.now() >= reset, paused);
        }
        assert_eq!(harness.os.starts().len(), 2);
        assert_eq!(harness.unit(&claim).attempt, 1);
    }
}

#[test]
fn a_mixed_lane_that_loses_its_claim_during_a_pause_launches_nothing() {
    let h = Harness::new();
    let claim = h.claim("pause");
    let mut store = h.store();
    let mut setup = h.setup(&mut store, &h.worker);
    let path = usage_path(&h);
    setup.settings.usage_file = Some(path.clone());
    setup.named_workers.insert(
        "editor".into(),
        std::sync::Arc::new(lane::Codex::new("test")),
    );
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let now = h.clock.now();
    lane::take_reading(
        lane::Plan::Claude,
        &path,
        &five_hour(97, reset_of(&h)),
        now,
        now,
    )
    .unwrap();
    let db = h.db.clone();
    h.clock.on_sleep(move |now| {
        let mut store = store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        Tracker::new(&mut store)
            .release(claim.unit.id, claim.attempt, "released while paused", now)
            .unwrap();
    });
    assert!(matches!(
        cx.session(&workspace, &ask("paused")),
        Err(Stop::ClaimLost)
    ));
    assert!(h.os.starts().is_empty());
    assert!(tracker::open_lane_waits(&h.sql()).unwrap().is_empty());
}

#[test]
fn codex_quota_only_exempts_a_failed_turn_without_submission() {
    for submitted in [false, true] {
        let h = Harness::new();
        let claim = h.claim("quota");
        let mut store = h.store();
        let path = usage_path(&h);
        let worker = lane::Codex::new("test");
        let mut setup = h.setup(&mut store, &worker);
        setup.settings.usage_file = Some(path.clone());
        setup.settings.tools_command = Some(vec!["wf".into(), "mcp".into()]);
        let mut cx = Cx::new(&mut setup, &claim);
        let tree = cx.workspace().unwrap();
        let mut plan = ended_by_the_limit(
            "kept",
            r#"{"type":"turn.failed","error":{"code":"usage_limit_reached","message":"quota"}}"#,
        );
        if submitted {
            plan.submits.push((lane::Submitted::Done, "done".into()));
        }
        h.plan(plan);
        let result = cx.session(&tree, &ask("limit"));
        if submitted {
            assert!(matches!(result, Ok(Said::Done { .. })));
        } else {
            assert!(matches!(result, Err(Stop::CalledOff { .. })));
        }
        assert!(!path.exists());
        assert_eq!(
            lane::read_usage(&lane::Plan::Codex.file(&path))
                .limit_hit
                .is_some(),
            !submitted
        );
    }
}

#[test]
fn a_codex_session_leaves_the_reading_its_history_holds_in_the_codex_usage_file() {
    let native = "00000000-0000-7000-8000-000000000004";
    for has_history in [true, false] {
        let h = Harness::new();
        let claim = h.claim("greet");
        let path = usage_path(&h);
        let reset = Timestamp::from_second(reset_of(&h).as_second()).unwrap();
        let sessions = h.dir.path().join("sessions");
        if has_history {
            let day = sessions.join("2026/01/01");
            std::fs::create_dir_all(&day).unwrap();
            let event = serde_json::json!({"type": "event_msg", "payload": {
                "type": "token_count",
                "rate_limits": {
                    "primary": {"used_percent": 92.5, "window_minutes": 10_080, "resets_at": reset.as_second()},
                    "secondary": null,
                },
            }});
            std::fs::write(
                day.join(format!("rollout-{native}.jsonl")),
                event.to_string(),
            )
            .unwrap();
        }
        let mut worker = lane::Codex::new("test");
        worker.sessions = Some(sessions);
        let mut store = h.store();
        let mut setup = h.setup(&mut store, &worker);
        setup.settings.usage_file = Some(path.clone());
        setup.settings.tools_command = Some(vec!["wf".into(), "mcp".into()]);
        let mut cx = Cx::new(&mut setup, &claim);
        let tree = cx.workspace().unwrap();
        h.plan(SessionPlan {
            output: Some(
                serde_json::json!({"type": "thread.started", "thread_id": native}).to_string(),
            ),
            ..SessionPlan::done("hello, world")
        });
        let (said, logs) = captured(|| cx.session(&tree, &ask("greet")).unwrap());
        assert!(matches!(said, Said::Done { .. }));
        let logged = logs.named("usage.read");
        assert_eq!(logged.len(), usize::from(has_history), "{logged:?}");
        for fields in logged {
            assert_eq!(fields["provider"], "codex");
            assert_eq!(fields["window"], "seven_day");
            assert_eq!(fields["used_percent"], "93");
            assert_eq!(fields["resets_at"], reset.to_string());
        }
        let kept = lane::read_usage(&lane::Plan::Codex.file(&path));
        assert_eq!(kept.five_hour, None);
        assert_eq!(
            kept.seven_day.map(|reading| reading.window),
            has_history.then_some(Window {
                used_percent: 93,
                resets_at: reset,
                refused: false,
            })
        );
        assert!(!path.exists(), "Claude's file is left alone");
    }
}

#[test]
fn a_program_reads_a_hold_by_the_rule_the_wait_uses_and_a_replay_answers_the_same() {
    use lane::WorkerChoice;
    let h = Harness::new();
    let claim = h.claim("pause");
    let path = usage_path(&h);
    let now = h.clock.now();
    let reset = now + SignedDuration::from_mins(4);
    lane::take_reading(
        lane::Plan::Codex,
        &lane::Plan::Codex.file(&path),
        &five_hour(97, reset),
        now,
        now,
    )
    .unwrap();
    let read = || {
        let mut store = h.store();
        let mut setup = h.setup(&mut store, &h.worker);
        setup.settings.usage_file = Some(path.clone());
        setup.named_workers.insert(
            "editor".into(),
            std::sync::Arc::new(lane::Codex::new("test")),
        );
        let mut cx = Cx::new(&mut setup, &claim);
        let tree = cx.workspace().unwrap();
        [WorkerChoice::default(), WorkerChoice::named("editor")]
            .map(|choice| cx.plan_pause(&tree, &choice).unwrap())
    };
    let [default, editor] = read();
    assert_eq!(default, None);
    assert_eq!(editor.as_ref().unwrap().until, reset);
    h.clock.advance(SignedDuration::from_mins(5));
    assert_eq!(read(), [default, editor]);
}

fn open_a_run(harness: &Harness) {
    let one_lane = tracker::Up {
        lanes: Some(1),
        ..tracker::Up::default()
    };
    tracker::Runs::new(&mut harness.store())
        .up(&one_lane, harness.clock.now())
        .unwrap();
}

fn set_level(db: &Path, percent: u32, provider: Option<&str>, now: Timestamp) {
    set_level_for(db, tracker::SetFor::OpenRun, percent, provider, now);
}

fn set_level_for(
    db: &Path,
    set_for: tracker::SetFor<'_>,
    percent: u32,
    provider: Option<&str>,
    now: Timestamp,
) {
    let id = uuid::Uuid::from_u128(support::STORE_ID);
    let mut store = store::Store::open(db, id).unwrap();
    let level = tracker::NewSetting {
        worker: None,
        value: tracker::SettingValue::PauseBelow {
            percent,
            provider: provider.map(str::to_owned),
        },
    };
    tracker::Runs::new(&mut store)
        .acting(&tracker::Acting::new("overseer-1", "the plan is mine today").unwrap())
        .set(set_for, &[level], now)
        .unwrap();
}

fn set_level_after(harness: &Harness, minutes: i64, percent: u32) -> Timestamp {
    let at = harness.clock.now() + SignedDuration::from_mins(minutes);
    let db = harness.db.clone();
    let armed = std::sync::atomic::AtomicBool::new(true);
    harness.clock.on_sleep(move |now| {
        if now >= at && armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            set_level(&db, percent, None, now);
        }
    });
    at
}

fn left_until(harness: &Harness, percent_left: u32, reset: Timestamp) -> std::path::PathBuf {
    let usage = usage_path(harness);
    let now = harness.clock.now();
    let limits = five_hour(100 - percent_left, reset);
    lane::take_reading(lane::Plan::Claude, &usage, &limits, now, now).unwrap();
    usage
}

fn assert_soon_after(what: &str, at: Timestamp, set: Timestamp) {
    assert!(
        at >= set && at <= set + SignedDuration::from_mins(2),
        "{what} at {at}, the level was set at {set}"
    );
}

#[test]
fn a_pause_names_the_operator_who_set_the_level() {
    let harness = Harness::new();
    open_a_run(&harness);
    let usage = left_until(&harness, 20, reset_of(&harness));
    let now = harness.clock.now();
    let mut store = harness.store();
    let level = tracker::NewSetting {
        worker: None,
        value: tracker::SettingValue::PauseBelow {
            percent: 30,
            provider: None,
        },
    };
    let acting = tracker::Acting::new(tracker::OWNER_ACTOR, "save some for later").unwrap();
    let changed = tracker::Runs::new(&mut store)
        .acting(&acting)
        .set(tracker::SetFor::OpenRun, &[level], now)
        .unwrap();
    assert_eq!(changed.after[0].by, tracker::OWNER_ACTOR);
    let plan = lane::Plan::Claude.with_level(&store, 8).unwrap();
    assert_eq!(
        plan.pause_in(&usage, now).unwrap().why,
        "claude: 20% of the 5-hour window is left, under the 30% the lanes keep (set for run 1 by the operator)"
    );
}

#[test]
fn a_level_set_over_what_is_left_stops_new_sessions_and_not_the_one_that_runs() {
    let harness = Harness::new();
    open_a_run(&harness);
    let reset = reset_of(&harness);
    let usage = left_until(&harness, 20, reset);
    let (first, second) = (add(&harness, "greet"), add(&harness, "greet again"));
    let mut running = SessionPlan::done("hello, world");
    running.then = vec![Observed::Running {
        pid: 5,
        memory_in_use: None,
    }];
    harness.plan(running);
    harness.plan(SessionPlan::done("hello, world"));
    let (os, db) = (std::sync::Arc::clone(&harness.os), harness.db.clone());
    let armed = std::sync::atomic::AtomicBool::new(true);
    harness.clock.on_sleep(move |now| {
        if let Some(session) = os.starts().last()
            && armed.swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            set_level(&db, 30, None, now);
            os.set(&session.name, exited(0));
        }
    });
    let (_, logs) = captured(|| work(&harness, Some(&usage), 3, session_only));
    harness.clock.clear_on_sleep();
    assert!(done_at(&harness, first) < reset);
    assert_eq!(sessions_launched_at(&harness, first).len(), 1);
    let claimed = claimed_at(&harness, second);
    assert_just_after_reset("claimed", claimed[0], reset);
    let paused = logs.named("lane.paused_for_usage");
    assert_eq!(paused.len(), 1, "{paused:?}");
    assert_eq!(
        paused[0]["why"],
        "claude: 20% of the 5-hour window is left, under the 30% the lanes keep (set for run 1 by overseer-1)"
    );
}

#[test]
fn a_lane_paused_under_the_default_claims_again_once_the_level_is_set_to_0() {
    let harness = Harness::new();
    open_a_run(&harness);
    let usage = left_until(&harness, 5, reset_of(&harness));
    let unit = add(&harness, "greet");
    harness.plan(SessionPlan::done("hello, world"));
    let set = set_level_after(&harness, 3, 0);
    let (_, logs) = captured(|| work(&harness, Some(&usage), 3, session_only));
    harness.clock.clear_on_sleep();
    assert_soon_after("claimed", claimed_at(&harness, unit)[0], set);
    let paused = logs.named("lane.paused_for_usage");
    let why = &paused[0]["why"];
    assert!(why.contains("under the 8%"), "{why}");
    assert!(why.contains("the factory's default"), "{why}");
}

#[test]
fn a_session_that_waits_with_its_claim_starts_once_the_level_is_set_to_0() {
    let harness = Harness::new();
    open_a_run(&harness);
    let usage = left_until(&harness, 5, reset_of(&harness));
    let claim = harness.claim("greet");
    harness.plan(SessionPlan::done("hello, world"));
    let set = set_level_after(&harness, 3, 0);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.usage_file = Some(usage);
    let mut cx = Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    cx.session(&tree, &ask("greet")).unwrap();
    harness.clock.clear_on_sleep();
    assert_soon_after("launched", harness.os.starts()[0].launched_at, set);
}

#[test]
fn a_lander_paused_under_a_level_takes_what_waits_once_the_level_is_lowered() {
    let harness = Harness::new();
    open_a_run(&harness);
    let unit = handed_off(&harness);
    let usage = left_until(&harness, 20, reset_of(&harness));
    set_level(&harness.db, 30, None, harness.clock.now());
    assert!(land(&harness, &usage, Mode::Once).is_empty());
    let set = harness.clock.now();
    set_level(&harness.db, 0, None, set);
    harness.plan(SessionPlan::says(Submitted::Done, "looked"));
    assert_eq!(land(&harness, &usage, Mode::Once).len(), 1);
    assert_soon_after("taken", times_of(&harness, unit, Event::Take)[0], set);
}

#[test]
fn at_level_0_a_refusal_by_the_provider_still_pauses_its_sessions_until_the_window_resets() {
    let harness = Harness::new();
    open_a_run(&harness);
    set_level(&harness.db, 0, None, harness.clock.now());
    let reset = reset_of(&harness);
    let usage = usage_path(&harness);
    let unit = add(&harness, "greet");
    harness.plan(ended_by_the_limit("draft", &limit_hit_output(reset)));
    harness.plan(SessionPlan::done("hello, world"));
    work(&harness, Some(&usage), 3, session_only);
    let launched = sessions_launched_at(&harness, unit);
    assert_eq!(launched.len(), 2, "{launched:?}");
    assert!(launched[0] < reset);
    assert_just_after_reset("launched", launched[1], reset);
}

#[test]
fn a_level_for_one_provider_leaves_the_others_as_it_was() {
    use lane::Plan;
    let harness = Harness::new();
    open_a_run(&harness);
    let levels = || {
        let store = harness.store();
        [Plan::Claude, Plan::Codex].map(|plan| plan.with_level(&store, 8).unwrap().level.percent)
    };
    assert_eq!(levels(), [8, 8]);
    set_level(&harness.db, 30, Some("codex"), harness.clock.now());
    assert_eq!(levels(), [8, 30]);
    set_level(&harness.db, 0, None, harness.clock.now());
    assert_eq!(levels(), [0, 30], "one provider's own level counts first");
}

fn add_of_kind(harness: &Harness, kind: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add(kind, "Say hello.", kind, harness.clock.now())
        .unwrap()
}

fn state_of(harness: &Harness, unit: UnitId) -> State {
    Tracker::new(&mut harness.store())
        .show(unit)
        .unwrap()
        .0
        .state
}

fn two_sessions(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    for prompt in ["first", "second"] {
        assert!(matches!(
            cx.session(&workspace, &ask(prompt))?,
            Said::Done { .. }
        ));
    }
    Ok(Outcome::finished(unit.title.clone()))
}

fn look_once(harness: &Harness, usage: &Path, program: lane::Program) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.usage_file = Some(usage.to_path_buf());
    let programs = ["unit", "slow"]
        .into_iter()
        .fold(Programs::new(), |programs, kind| {
            programs.with(kind, program)
        });
    let settled = lane::work(&mut setup, &programs, Mode::Once).unwrap();
    assert!(
        !setup.watched.found_nothing(),
        "a queue that holds a unit under its level is not empty"
    );
    settled
}

#[test]
fn a_unit_at_level_0_runs_every_session_under_a_paused_run_and_the_rest_stays_queued() {
    let harness = Harness::new();
    open_a_run(&harness);
    let reset = reset_of(&harness);
    let usage = left_until(&harness, 5, reset);
    let (rest, repair) = (add(&harness, "rest"), add(&harness, "repair"));
    let now = harness.clock.now();
    set_level_for(&harness.db, tracker::SetFor::Unit(repair), 0, None, now);
    for _ in ["first", "second"] {
        harness.plan(SessionPlan::done("hello, world"));
    }
    let (settled, logs) = captured(|| look_once(&harness, &usage, two_sessions));
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(state_of(&harness, repair), State::Done);
    let launched = sessions_launched_at(&harness, repair);
    assert_eq!(launched.len(), 2);
    assert!(launched[1] < reset, "{launched:?}, the reset is at {reset}");
    let passed = logs.named("lane.passed_over_for_level");
    assert_eq!(passed.len(), 1, "{passed:?}");
    assert_eq!(passed[0]["passed_over"], format!("unit {rest}"));
    assert!(passed[0]["why"].contains("under the 8%"), "{passed:?}");

    assert!(look_once(&harness, &usage, two_sessions).is_empty());
    assert_eq!(state_of(&harness, rest), State::Queued);
    assert!(harness.clock.now() < reset);
    assert_eq!(tracker::open_lane_waits(&harness.sql()).unwrap().len(), 1);
}

#[test]
fn a_kind_whose_level_is_over_what_is_left_is_passed_over_and_the_lane_takes_the_next() {
    let harness = Harness::new();
    let usage = left_until(&harness, 20, reset_of(&harness));
    let (slow, other) = (add_of_kind(&harness, "slow"), add_of_kind(&harness, "unit"));
    let now = harness.clock.now();
    set_level_for(&harness.db, tracker::SetFor::Kind("slow"), 50, None, now);
    harness.plan(SessionPlan::done("hello, world"));
    assert_eq!(look_once(&harness, &usage, session_only).len(), 1);
    assert_eq!(state_of(&harness, other), State::Done);

    let (settled, logs) = captured(|| look_once(&harness, &usage, session_only));
    assert!(settled.is_empty(), "{settled:?}");
    assert_eq!(state_of(&harness, slow), State::Queued);
    assert_eq!(logs.named("lane.paused_for_usage").len(), 0);
    let idle = &logs.named("lane.under_their_level")[0]["waits"];
    assert!(
        idle.contains("under the 50% the lanes keep (set for kind slow by overseer-1)"),
        "{idle}"
    );

    set_level_for(&harness.db, tracker::SetFor::Unit(slow), 10, None, now);
    harness.plan(SessionPlan::done("hello, world"));
    assert_eq!(look_once(&harness, &usage, session_only).len(), 1);
    assert_eq!(state_of(&harness, slow), State::Done);
}

#[test]
fn a_refusal_by_the_provider_stops_a_unit_at_level_0_too() {
    let harness = Harness::new();
    let usage = usage_path(&harness);
    let (now, reset) = (harness.clock.now(), reset_of(&harness));
    let mut refused = five_hour(100, reset);
    refused.five_hour.as_mut().unwrap().refused = true;
    lane::take_reading(lane::Plan::Claude, &usage, &refused, now, now).unwrap();
    let unit = add(&harness, "repair");
    set_level_for(&harness.db, tracker::SetFor::Unit(unit), 0, None, now);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.usage_file = Some(usage);
    let programs = Programs::new().with("unit", session_only);
    let settled = lane::work(&mut setup, &programs, Mode::Once).unwrap();
    assert!(settled.is_empty(), "{settled:?}");
    assert_eq!(state_of(&harness, unit), State::Queued);
}

#[test]
fn a_paused_lander_lands_the_unit_at_level_0_and_leaves_an_earlier_one_waiting() {
    let harness = Harness::new();
    open_a_run(&harness);
    let [rest, repair, another] = ["rest", "repair", "another"].map(|_| handed_off(&harness));
    let usage = left_until(&harness, 5, reset_of(&harness));
    let now = harness.clock.now();
    set_level_for(&harness.db, tracker::SetFor::Unit(repair), 0, None, now);
    set_level_for(&harness.db, tracker::SetFor::Unit(another), 7, None, now);
    harness.plan(SessionPlan::says(Submitted::Done, "looked"));
    let both_held = [
        (format!("unit {rest}"), "under the 8%"),
        (format!("unit {another}"), "under the 7%"),
    ];
    let named_as_passed_over = |lands: usize| {
        let (landed, logs) = captured(|| land(&harness, &usage, Mode::Once));
        assert_eq!(landed.len(), lands);
        let passed = logs.named("lane.passed_over_for_level");
        assert_eq!(passed.len(), 2, "{passed:?}");
        for (unit, level) in &both_held {
            assert!(
                passed
                    .iter()
                    .any(|event| event["passed_over"] == *unit && event["why"].contains(level)),
                "{unit} {level}: {passed:?}"
            );
        }
    };
    named_as_passed_over(1);
    assert_eq!(times_of(&harness, repair, Event::Take).len(), 1);
    named_as_passed_over(0);
    assert!(times_of(&harness, rest, Event::Take).is_empty());
}
