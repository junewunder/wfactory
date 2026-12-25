#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use lane::{Clock, Cx, Mode, Outcome, Program, Settle, Settled, Stop};
use machines::unit::State;
use os::{Build, Observed};
use support::{
    CRASH, GREETING, Harness, SessionPlan, ask, effects, exited, first_build, fix_and_check,
    fix_and_gate, fix_and_hand_off, git, next_build, outcome_of, quiet_crashes, starts_of,
};
use tracker::{Claim, Tracker, Unit};

fn session_then_crash(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    cx.session(&workspace, &ask(&unit.body))?;
    std::panic::panic_any(CRASH);
}

fn ask_that_may_prove(body: &str) -> lane::Ask {
    lane::Ask {
        may_start: vec![lane::Run::from(&support::run_check("build", "make"))],
        may_prove: vec![lane::Run::from(&support::run_check("prove", "cargo test"))],
        ..ask(body)
    }
}

fn watched_session_then_crash(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let asked = lane::Ask {
        silent_after: Some(SignedDuration::from_mins(5)),
        ..ask(&unit.body)
    };
    cx.session(&workspace, &asked)?;
    std::panic::panic_any(CRASH);
}

fn fix_with_other_offers(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let asked = lane::Ask {
        may_run: vec![support::run_check("other tests", "cargo nextest run")],
        may_start: vec![lane::Run::from(&support::run_check("build", "cargo build"))],
        may_prove: vec![lane::Run::from(&support::run_check(
            "prove",
            "cargo test --no-fail-fast",
        ))],
        asks_once_for: vec![String::from("tell_owner")],
        ..ask(&unit.body)
    };
    land_what_was_said(cx, &workspace, &asked)
}

fn fix_with_nothing_offered(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let asked = lane::Ask {
        may_run: Vec::new(),
        ..ask(&unit.body)
    };
    land_what_was_said(cx, &workspace, &asked)
}

fn fix_offered_a_proof(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    land_what_was_said(cx, &workspace, &ask_that_may_prove(&unit.body))
}

fn proving_session_then_crash(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    cx.session(&workspace, &ask_that_may_prove(&unit.body))?;
    std::panic::panic_any(CRASH);
}

const LEFT_OUT_AT_THEIR_DEFAULT: &[&str] = &[
    "memory_needed",
    "slots",
    "may_start",
    "may_prove",
    "read_first",
    "worker",
    "continues",
    "silent_after",
    "asks_once_for",
];

fn ask_naming_every_field(body: &str) -> lane::Ask {
    lane::Ask {
        prompt: body.to_owned(),
        time_limit: SignedDuration::from_mins(10),
        memory_max: None,
        may_run: vec![support::run_check("tests", "cargo test")],
        memory_needed: None,
        slots: Vec::new(),
        may_start: Vec::new(),
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    }
}

fn fix_with_fields_at_their_default(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    land_what_was_said(cx, &workspace, &ask_naming_every_field(&unit.body))
}

fn fix_continuing_an_earlier_session(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let asked = lane::Ask {
        continues: Some(serde_json::from_str(r#"{"id": "an-earlier-session"}"#).unwrap()),
        ..ask(&unit.body)
    };
    land_what_was_said(cx, &workspace, &asked)
}

fn session_input(harness: &Harness) -> serde_json::Value {
    let input: String = harness
        .sql()
        .query_row(
            "SELECT input FROM effect WHERE kind = 'session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&input).unwrap()
}

fn assert_left_out(harness: &Harness) {
    let input = session_input(harness);
    for field in LEFT_OUT_AT_THEIR_DEFAULT {
        assert!(input.get(field).is_none(), "{field} in {input}");
    }
}

fn fix_with_another_prompt(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let asked = ask(&format!("{}\n\nSay it warmly.", unit.body));
    land_what_was_said(cx, &workspace, &asked)
}

fn fix_with_a_setting_added(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let asked = ask_that_may_prove(&format!("{}\n\nProve it.", unit.body));
    land_what_was_said(cx, &workspace, &asked)
}

fn fix_with_a_setting_changed(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut asked = ask(&unit.body);
    asked.time_limit += SignedDuration::from_mins(1);
    land_what_was_said(cx, &workspace, &asked)
}

const REVIEW: &str = "Review the greeting.";

fn reviewed(
    cx: &mut Cx<'_>,
    unit: &Unit,
    prompt: &str,
    asks_what_else: bool,
) -> Result<lane::Reviewed, Stop> {
    let workspace = cx.workspace()?;
    let lane::Said::Done { candidate, .. } = cx.session(&workspace, &ask(&unit.body))? else {
        unreachable!("the session was planned to be done");
    };
    let review = lane::ReviewAsk {
        prompt: prompt.to_owned(),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else,
        another_approach: None,
    };
    cx.review(&workspace, &candidate, &review)
}

fn review_then_crash(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    reviewed(cx, unit, REVIEW, false)?;
    std::panic::panic_any(CRASH);
}

fn another_review(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let reviewed = reviewed(cx, unit, "Review the greeting for secrets.", false)?;
    unreachable!("no other review's verdict may stand for this one: {reviewed:?}");
}

fn fix_by_a_named_worker(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let asked = lane::Ask {
        worker: Some(lane::WorkerChoice::model("opus")),
        ..ask(&unit.body)
    };
    land_what_was_said(cx, &workspace, &asked)
}

fn review_that_asks_what_else(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let lane::Reviewed::Fix { findings } = reviewed(cx, unit, REVIEW, true)? else {
        unreachable!("the review was planned to ask for a fix");
    };
    Ok(Outcome::Cant { why: findings })
}

const NOTES: &str = "notes.md";

fn fix_with_another_first_step(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    cx.gather(&workspace, NOTES, |_| {
        Ok::<_, String>(String::from("Say it warmly."))
    })?;
    land_what_was_said(cx, &workspace, &ask(&unit.body))
}

fn fix_twice_with_another_prompt(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let asked = ask(&format!("{}\n\nSay it warmly.", unit.body));
    cx.session(&workspace, &asked)?;
    land_what_was_said(cx, &workspace, &asked)
}

fn land_what_was_said(
    cx: &mut Cx<'_>,
    workspace: &lane::Workspace,
    asked: &lane::Ask,
) -> Result<Outcome, Stop> {
    let said = cx.session(workspace, asked)?;
    let candidate = match outcome_of(said) {
        Ok(outcome) => return Ok(outcome),
        Err(lane::Said::Done { candidate, .. }) => candidate,
        Err(other) => unreachable!("{other:?}"),
    };
    match cx.check(workspace, &candidate, &support::greeting_checks())? {
        lane::Verdict::Pass(checked) => Ok(support::outcome_of_land(cx.land(
            workspace,
            checked,
            &[],
        )?)),
        other => Ok(Outcome::Cant {
            why: format!("{other:?}"),
        }),
    }
}

fn run_on(harness: &Harness, build: Build, program: Program, claim: &Claim) -> Settled {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.build = build.into();
    lane::run(&mut setup, program, claim)
}

fn crashes(harness: &Harness, program: Program, claim: &Claim) {
    crashes_on(harness, first_build(), program, claim);
}

fn crashes_on(harness: &Harness, build: Build, program: Program, claim: &Claim) {
    quiet_crashes();
    let crashed = catch_unwind(AssertUnwindSafe(|| run_on(harness, build, program, claim)));
    assert!(crashed.is_err(), "the run was meant to crash");
}

fn crash_while_the_session_runs(harness: &Harness, claim: &Claim) -> os::JobName {
    crash_while_the_session_of(harness, fix_and_check, claim)
}

fn crash_while_the_session_of(harness: &Harness, program: Program, claim: &Claim) -> os::JobName {
    harness.plan(SessionPlan {
        then: vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::done("hello, world")
    });
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(CRASH);
        }
    });
    crashes(harness, program, claim);
    harness.clock.clear_on_sleep();
    starts_of(harness, "claude")[0].name.clone()
}

fn ends_after_three_sleeps(harness: &Harness, session: &os::JobName) {
    let os = Arc::clone(&harness.os);
    let sleeps = AtomicU32::new(0);
    let name = session.clone();
    harness.clock.on_sleep(move |_| {
        if sleeps.fetch_add(1, Ordering::SeqCst) == 2 {
            os.set(&name, exited(0));
        }
    });
}

fn not_counted(harness: &Harness, claim: &Claim) -> Option<String> {
    tracker::not_counted(&harness.sql(), claim.unit.id, claim.attempt).unwrap()
}

fn builds_of_steps(harness: &Harness) -> Vec<Option<String>> {
    harness
        .sql()
        .prepare("SELECT build FROM effect ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn a_step_names_the_build_that_began_it() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = run_on(&harness, first_build(), fix_and_check, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    let builds = builds_of_steps(&harness);
    assert!(!builds.is_empty());
    assert!(
        builds
            .iter()
            .all(|build| build.as_deref() == Some(first_build().hex())),
        "{builds:?}"
    );
}

#[test]
fn fields_left_out_at_their_default_replay_a_finished_step_across_builds() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    crashes(&harness, session_then_crash, &claim);
    assert_left_out(&harness);
    let settled = run_on(
        &harness,
        next_build(),
        fix_with_fields_at_their_default,
        &claim,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(harness.unit(&claim).state, State::Done);
    let builds = builds_of_steps(&harness);
    assert_eq!(
        builds[1].as_deref(),
        Some(first_build().hex()),
        "{builds:?}"
    );
    assert_eq!(builds[2].as_deref(), Some(next_build().hex()), "{builds:?}");
}

#[test]
fn fields_left_out_at_their_default_replay_a_step_in_flight_across_builds_and_wait_on_its_job() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let session = crash_while_the_session_runs(&harness, &claim);
    assert_left_out(&harness);
    ends_after_three_sleeps(&harness, &session);
    let settled = run_on(
        &harness,
        next_build(),
        fix_with_fields_at_their_default,
        &claim,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert!(harness.os.stops().is_empty(), "{:?}", harness.os.stops());
}

#[test]
fn the_same_change_within_one_build_diverges_and_escalates_once_its_session_is_stopped() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let session = crash_while_the_session_runs(&harness, &claim);
    harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    let settled = run_on(&harness, first_build(), fix_with_another_prompt, &claim);
    assert!(
        matches!(settled.ended, Err(Stop::Diverged { seq: 1, .. })),
        "{settled:?}"
    );
    assert!(
        matches!(&settled.settle, Settle::Escalate { reason } if reason.starts_with(lane::DIVERGED)),
        "{settled:?}"
    );
    assert_eq!(harness.unit(&claim).state, State::Stuck);
    assert_eq!(not_counted(&harness, &claim), None);
    assert_eq!(harness.os.stops(), vec![session]);
}

#[test]
fn a_field_set_across_builds_that_the_journal_left_out_is_handed_back_uncounted() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    crashes(&harness, session_then_crash, &claim);
    assert!(session_input(&harness).get("continues").is_none());
    let settled = run_on(
        &harness,
        next_build(),
        fix_continuing_an_earlier_session,
        &claim,
    );
    let Err(stop @ Stop::FromAnotherBuild { seq: 1, .. }) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert!(stop.to_string().contains("an-earlier-session"), "{stop}");
    assert_eq!(harness.unit(&claim).state, State::Queued);
    assert_eq!(not_counted(&harness, &claim), Some(stop.to_string()));
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn a_finished_session_another_build_asks_otherwise_replays_under_the_input_it_began() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    crashes(&harness, session_then_crash, &claim);
    let began = session_input(&harness);
    let settled = run_on(&harness, next_build(), fix_with_another_prompt, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(session_input(&harness), began);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(not_counted(&harness, &claim), None);
}

#[test]
fn a_finished_session_replays_on_a_build_that_adds_a_setting_and_the_log_names_the_setting() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    crashes(&harness, session_then_crash, &claim);
    let began = session_input(&harness);
    let (settled, log) =
        support::captured(|| run_on(&harness, next_build(), fix_with_a_setting_added, &claim));
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(session_input(&harness), began);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(not_counted(&harness, &claim), None);
    let kept = log.named("step.kept_begun_input");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["added"], "may_prove, may_start");
}

#[test]
fn a_finished_session_replays_whatever_commands_another_build_offers_and_the_log_names_them() {
    for (moves_to, changed, added) in [
        (
            fix_with_other_offers as Program,
            "may_prove, may_run, may_start",
            Some("asks_once_for"),
        ),
        (
            fix_with_nothing_offered as Program,
            "may_prove, may_run, may_start",
            None,
        ),
    ] {
        let harness = Harness::new();
        let claim = harness.claim("fix the greeting");
        harness.plan(SessionPlan::done("hello, world"));
        crashes(&harness, proving_session_then_crash, &claim);
        let began = session_input(&harness);
        let (settled, log) = support::captured(|| run_on(&harness, next_build(), moves_to, &claim));
        assert!(
            matches!(settled.ended, Ok(Outcome::Landed(_))),
            "{settled:?}"
        );
        assert_eq!(session_input(&harness), began);
        assert_eq!(starts_of(&harness, "claude").len(), 1);
        assert_eq!(not_counted(&harness, &claim), None);
        let kept = &log.named("step.kept_begun_input")[0];
        assert_eq!(kept["changed"], changed);
        assert_eq!(kept.get("added").map(String::as_str), added);
    }
}

fn check_then_crash(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    passes_a_check(cx, unit, &support::greeting_checks())?;
    std::panic::panic_any(CRASH);
}

fn check_by_another_command(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let gate = [support::check("greeting", "check-greeting --strict")];
    let passed = passes_a_check(cx, unit, &gate)?;
    unreachable!("a pass of the old command must not stand for the new one: {passed:?}");
}

fn passes_a_check(
    cx: &mut Cx<'_>,
    unit: &Unit,
    gate: &[lane::Check],
) -> Result<lane::Verdict, Stop> {
    let workspace = cx.workspace()?;
    let lane::Said::Done { candidate, .. } = cx.session(&workspace, &ask(&unit.body))? else {
        unreachable!("the session was planned to be done");
    };
    cx.check(&workspace, &candidate, gate)
}

#[test]
fn a_passed_check_never_stands_for_the_other_command_another_build_checks_with() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    crashes(&harness, check_then_crash, &claim);
    let settled = run_on(&harness, next_build(), check_by_another_command, &claim);
    assert!(
        matches!(settled.ended, Err(Stop::FromAnotherBuild { seq: 2, .. })),
        "{settled:?}"
    );
    assert!(not_counted(&harness, &claim).is_some());
}

#[test]
fn a_session_in_flight_keeps_going_on_a_build_that_offers_it_another_command() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let session = crash_while_the_session_of(&harness, fix_offered_a_proof, &claim);
    let began = session_input(&harness);
    ends_after_three_sleeps(&harness, &session);
    let settled = run_on(&harness, next_build(), fix_with_other_offers, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(session_input(&harness), began);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert!(harness.os.stops().is_empty(), "{:?}", harness.os.stops());
    assert_eq!(not_counted(&harness, &claim), None);
}

#[test]
fn a_session_in_flight_keeps_going_on_a_build_that_adds_a_setting() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let session = crash_while_the_session_runs(&harness, &claim);
    let began = session_input(&harness);
    ends_after_three_sleeps(&harness, &session);
    let settled = run_on(&harness, next_build(), fix_with_a_setting_added, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(session_input(&harness), began);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert!(harness.os.stops().is_empty(), "{:?}", harness.os.stops());
    assert_eq!(not_counted(&harness, &claim), None);
}

#[test]
fn a_session_is_handed_back_by_a_build_that_changes_or_drops_a_setting_or_names_another_worker() {
    let begins_and_moves = |begins: Program, moves_to: Program| {
        let harness = Harness::new();
        let claim = harness.claim("fix the greeting");
        harness.plan(SessionPlan::done("hello, world"));
        crashes(&harness, begins, &claim);
        let settled = run_on(&harness, next_build(), moves_to, &claim);
        assert!(
            matches!(settled.ended, Err(Stop::FromAnotherBuild { seq: 1, .. })),
            "{settled:?}"
        );
        assert!(not_counted(&harness, &claim).is_some());
    };
    begins_and_moves(session_then_crash, fix_with_a_setting_changed);
    begins_and_moves(session_then_crash, fix_by_a_named_worker);
    begins_and_moves(watched_session_then_crash, fix_with_another_prompt);
}

#[test]
fn a_finished_review_replays_on_a_build_that_adds_a_setting_and_ends_as_the_build_that_began_it_would()
 {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello there"));
    harness.plan_review(SessionPlan::says(lane::Submitted::Fix, "say hello, world"));
    crashes(&harness, review_then_crash, &claim);
    let settled = run_on(&harness, next_build(), review_that_asks_what_else, &claim);
    assert!(
        matches!(&settled.ended, Ok(Outcome::Cant { why }) if why == "say hello, world"),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 2);
    assert_eq!(not_counted(&harness, &claim), None);
}

#[test]
fn a_finished_review_never_stands_for_a_review_another_build_asks_in_other_words() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan_review(SessionPlan::says(lane::Submitted::Pass, "right"));
    crashes(&harness, review_then_crash, &claim);
    let settled = run_on(&harness, next_build(), another_review, &claim);
    assert!(
        matches!(settled.ended, Err(Stop::FromAnotherBuild { seq: 2, .. })),
        "{settled:?}"
    );
    assert!(not_counted(&harness, &claim).is_some());
}

#[test]
fn a_session_begun_by_another_build_that_never_started_its_job_is_handed_back_and_not_started_with_the_old_prompt()
 {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    crash_while_the_session_runs(&harness, &claim);
    harness.sql().execute("DELETE FROM job", []).unwrap();
    let settled = run_on(&harness, next_build(), fix_with_another_prompt, &claim);
    assert!(
        matches!(settled.ended, Err(Stop::FromAnotherBuild { seq: 1, .. })),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert!(not_counted(&harness, &claim).is_some());
}

#[test]
fn a_session_in_flight_that_another_build_asks_otherwise_keeps_going_and_the_new_prompt_starts_at_the_next_session()
 {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let session = crash_while_the_session_runs(&harness, &claim);
    let began = session_input(&harness);
    ends_after_three_sleeps(&harness, &session);
    harness.plan(SessionPlan::says(
        lane::Submitted::Done,
        "it was already done",
    ));
    let settled = run_on(
        &harness,
        next_build(),
        fix_twice_with_another_prompt,
        &claim,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert!(harness.os.stops().is_empty(), "{:?}", harness.os.stops());
    assert_eq!(not_counted(&harness, &claim), None);
    let inputs: Vec<serde_json::Value> = harness
        .sql()
        .prepare("SELECT input FROM effect WHERE kind = 'session' ORDER BY seq")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|input| serde_json::from_str(&input.unwrap()).unwrap())
        .collect();
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    assert_eq!(inputs[0], began);
    assert!(
        inputs[1]["prompt"]
            .as_str()
            .unwrap()
            .ends_with("Say it warmly."),
        "{inputs:?}"
    );
    let started = starts_of(&harness, "claude");
    assert_eq!(started.len(), 2);
    assert!(support::prompt_of(&started[1]).contains("Say it warmly."));
    assert!(!support::prompt_of(&started[0]).contains("Say it warmly."));
}

#[test]
fn another_step_asked_across_builds_is_handed_back_uncounted_at_the_last_allowed_attempt() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    crashes(&harness, session_then_crash, &claim);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.build = next_build().into();
    setup.settings.max_attempts = 1;
    let settled = lane::run(&mut setup, fix_with_another_first_step, &claim);
    drop(setup);
    let Err(stop @ Stop::FromAnotherBuild { seq: 1, .. }) = &settled.ended else {
        panic!("{settled:?}");
    };
    let said = stop.to_string();
    assert!(
        said.contains(&format!("begun by wf build {}", first_build())),
        "{said}"
    );
    assert!(
        said.contains(&format!("on wf build {}", next_build())),
        "{said}"
    );
    assert!(said.contains(NOTES), "{said}");
    assert_eq!(
        settled.settle,
        Settle::Release {
            reason: said.clone()
        }
    );
    assert_eq!(settled.outcome_name(), "from_another_build");
    assert_eq!(harness.unit(&claim).state, State::Queued);
    assert_eq!(not_counted(&harness, &claim), Some(said));
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn an_attempt_handed_back_across_builds_is_not_one_of_the_lapses_that_park_a_unit() {
    let harness = Harness::new();
    let first = harness.claim("fix the greeting");
    let gone = |_: &str| true;
    for _ in 0..2 {
        harness
            .clock
            .advance(support::TTL + SignedDuration::from_secs(1));
        Tracker::new(&mut harness.store())
            .expire(harness.clock.now(), &gone)
            .unwrap();
        let next = harness.claim_next("lane");
        assert!(next.attempt > first.attempt);
        if next.attempt == 3 {
            harness.plan(SessionPlan::done("hello, world"));
            crashes(&harness, session_then_crash, &next);
            let settled = run_on(&harness, next_build(), fix_with_another_first_step, &next);
            assert!(
                matches!(settled.ended, Err(Stop::FromAnotherBuild { .. })),
                "{settled:?}"
            );
            assert_eq!(harness.unit(&next).state, State::Queued);
            let lapsed = tracker::lapsed_in_a_row(&harness.sql(), next.unit.id, 3).unwrap();
            assert_eq!(lapsed.len(), 2, "{lapsed:?}");
        }
    }
}

#[test]
fn a_session_in_flight_at_a_step_another_build_asks_otherwise_is_stopped_before_its_tree_goes_and_the_next_attempt_starts_from_its_work()
 {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let session = crash_while_the_session_runs(&harness, &claim);
    let tree = lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    let seen_at_stop: Arc<Mutex<Vec<(bool, String)>>> = Arc::default();
    let seen = Arc::clone(&seen_at_stop);
    let watched = tree.clone();
    harness.os.on_stop(move |_| {
        let greeting = std::fs::read_to_string(watched.join(GREETING)).unwrap_or_default();
        seen.lock().unwrap().push((watched.is_dir(), greeting));
        Some(support::ended(os::How::Signaled { signal: 15 }))
    });
    let settled = run_on(&harness, next_build(), fix_with_another_first_step, &claim);
    assert!(
        matches!(settled.ended, Err(Stop::FromAnotherBuild { seq: 1, .. })),
        "{settled:?}"
    );
    assert_eq!(harness.os.stops(), vec![session]);
    assert_eq!(
        *seen_at_stop.lock().unwrap(),
        vec![(true, String::from("hello, world"))],
        "the session is stopped while its tree still holds its work"
    );
    assert!(!tree.exists());
    assert_eq!(harness.unit(&claim).state, State::Queued);
    assert!(not_counted(&harness, &claim).is_some());
    let branch = harness.branch(claim.unit.id.0);
    assert_eq!(
        git(&harness.root, &["show", &format!("{branch}:{GREETING}")]),
        "hello, world"
    );
    let next = harness.claim_next("lane");
    assert_eq!(next.attempt, 2);
    harness.plan(SessionPlan::says(
        lane::Submitted::Done,
        "it was already done",
    ));
    let settled = run_on(&harness, next_build(), fix_with_another_first_step, &next);
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
}

#[test]
fn a_finished_step_whose_result_this_build_cannot_read_is_handed_back_uncounted() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    crashes(&harness, session_then_crash, &claim);
    let conn = harness.sql();
    let input: String = conn
        .query_row("SELECT input FROM effect WHERE seq = 0", [], |row| {
            row.get(0)
        })
        .unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF; DELETE FROM effect WHERE seq = 1; DELETE FROM effect WHERE seq = 0;",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 0, 'workspace', ?3, 0)",
        rusqlite::params![claim.unit.id.0, claim.attempt, input],
    )
    .unwrap();
    conn.execute(
        "UPDATE effect SET result = '{\"tree\": \"a shape no build reads\"}', ended_at = 1 WHERE seq = 0",
        [],
    )
    .unwrap();
    let settled = run_on(&harness, first_build(), fix_and_check, &claim);
    let Err(stop @ Stop::FromAnotherBuild { seq: 0, .. }) = &settled.ended else {
        panic!("{settled:?}");
    };
    let said = stop.to_string();
    assert!(said.contains(lane::BUILD_NOT_NAMED), "{said}");
    assert!(said.contains("a shape no build reads"), "{said}");
    assert!(said.contains("a result it can read"), "{said}");
    assert_eq!(harness.unit(&claim).state, State::Queued);
    assert_eq!(not_counted(&harness, &claim), Some(said));
}

fn hand_off_then_crash_while_landing(harness: &Harness) -> Claim {
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = run_on(harness, first_build(), fix_and_hand_off, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedOff(_))),
        "{settled:?}"
    );
    fn crashes_after_its_workspace(
        desk: &mut lane::Desk<'_, '_>,
        entries: &[lane::Entry],
    ) -> Vec<lane::Landing> {
        let landed: Result<(), Stop> = desk.land(&entries[0], |cx| {
            cx.workspace_to_land()?;
            std::panic::panic_any(CRASH)
        });
        unreachable!("{landed:?}")
    }
    quiet_crashes();
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.holder = String::from(lane::LANDER_HOLDER);
        lane::land_queue(
            &mut setup,
            crashes_after_its_workspace,
            &lane::LanderOf::Branch,
            Mode::Once,
        )
    }));
    assert!(crashed.is_err(), "the landing was meant to crash");
    assert_eq!(harness.unit(&claim).state, State::Landing);
    claim
}

fn ask_otherwise_at_the_landing_workspace(harness: &Harness, claim: &Claim) -> i64 {
    let conn = harness.sql();
    let (seq, input): (i64, String) = conn
        .query_row(
            "SELECT seq, input FROM effect WHERE kind = 'landing_workspace'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let mut asked: serde_json::Value = serde_json::from_str(&input).unwrap();
    let commit = asked
        .as_object_mut()
        .unwrap()
        .values_mut()
        .find(|value| value.is_string())
        .unwrap();
    *commit = serde_json::Value::from("0".repeat(40));
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys = OFF; DELETE FROM effect WHERE seq >= {seq};"
    ))
    .unwrap();
    conn.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build) VALUES (?1, ?2, ?3, 'landing_workspace', ?4, 0, ?5)",
        rusqlite::params![claim.unit.id.0, claim.attempt, seq, asked.to_string(), first_build().hex()],
    )
    .unwrap();
    seq
}

#[test]
fn a_landing_from_another_build_is_put_back_uncounted_and_lands_on_the_next_take() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let claim = hand_off_then_crash_while_landing(&harness);
    let seq = ask_otherwise_at_the_landing_workspace(&harness, &claim);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    setup.settings.build = next_build().into();
    let settled = lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        Mode::UntilEmpty,
    )
    .unwrap();
    drop(setup);
    assert_eq!(settled.len(), 2, "{settled:?}");
    assert!(
        matches!(settled[0].ended, Err(Stop::FromAnotherBuild { .. })),
        "{settled:?}"
    );
    assert_eq!(settled[0].outcome_name(), "put_back");
    assert!(matches!(settled[1].ended, Ok(Ok(_))), "{settled:?}");
    assert_eq!(harness.unit(&claim).state, State::Done);
    let put_backs: i64 = harness
        .sql()
        .query_row("SELECT put_backs FROM candidate", [], |row| row.get(0))
        .unwrap();
    assert_eq!(put_backs, 0);
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    let landing_steps: Vec<(i64, i64, String, bool)> = effects(&harness)
        .into_iter()
        .filter(|(_, step, kind, _)| *step >= seq && kind == "landing_workspace")
        .collect();
    assert_eq!(landing_steps.len(), 2, "{landing_steps:?}");
    assert!(landing_steps[1].1 > landing_steps[0].1, "{landing_steps:?}");
}

fn preview_of_the_landing(harness: &Harness, build: Build, lander: lane::Lander) -> lane::Preview {
    let dir = tempfile::tempdir().unwrap();
    let live = harness.state_dir.join("state.db");
    let mut store = store::Store::read_a_copy(&live, &dir.path().join("state.db")).unwrap();
    let (rows, calls) = (effects(harness), harness.os.calls().len());
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.build = build.into();
    let previews = lane::preview(&mut setup, &lane::Programs::new(), lander).unwrap();
    drop(setup);
    assert_eq!(effects(harness), rows, "a preview writes no step");
    assert_eq!(
        harness.os.calls().len(),
        calls,
        "a preview asks the OS nothing"
    );
    let [preview] = <[lane::Preview; 1]>::try_from(previews).unwrap();
    preview
}

#[test]
fn a_preview_says_a_landing_carries_on_with_the_step_after_those_it_replays() {
    let harness = Harness::new();
    let claim = hand_off_then_crash_while_landing(&harness);
    let preview = preview_of_the_landing(&harness, next_build(), lane::serial);
    assert_eq!(preview.unit, claim.unit.id);
    assert_eq!(preview.attempt, claim.attempt);
    assert_eq!(preview.state, State::Landing);
    assert!(
        matches!(
            &preview.fate,
            lane::Fate::CarriesOn { step: Some(_), step_kind: Some(kind), begun: false } if kind == "rebase"
        ),
        "{preview:?}"
    );
    assert!(
        !preview.session_begun,
        "the session came before the landing"
    );
}

#[test]
fn a_preview_says_a_landing_is_put_back_as_the_lander_then_does_and_it_holds_up_no_move() {
    let harness = Harness::new();
    let claim = hand_off_then_crash_while_landing(&harness);
    let seq = ask_otherwise_at_the_landing_workspace(&harness, &claim);
    let preview = preview_of_the_landing(&harness, next_build(), lane::serial);
    let lane::Fate::HandedBack { step, why } = &preview.fate else {
        panic!("{preview:?}");
    };
    assert_eq!(i64::from(*step), seq);
    assert!(!preview.holds_up_a_move());
    let swallowed =
        preview_of_the_landing(&harness, next_build(), swallows_the_hand_back_while_landing);
    assert_eq!(swallowed.fate, preview.fate);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.build = next_build().into();
    let of = lane::LanderOf::Branch;
    let settled = lane::land_queue(&mut setup, lane::serial, &of, Mode::Once).unwrap();
    assert_eq!(&settled[0].note(), why);
}

#[test]
fn a_preview_on_the_build_that_began_a_landing_says_it_diverges_as_the_lander_then_does() {
    let harness = Harness::new();
    let claim = hand_off_then_crash_while_landing(&harness);
    let seq = ask_otherwise_at_the_landing_workspace(&harness, &claim);
    let preview = preview_of_the_landing(&harness, first_build(), lane::serial);
    let lane::Fate::Diverges { step, why } = &preview.fate else {
        panic!("{preview:?}");
    };
    assert_eq!(i64::from(*step), seq);
    assert!(!preview.holds_up_a_move());
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let of = lane::LanderOf::Branch;
    let settled = lane::land_queue(&mut setup, lane::serial, &of, Mode::Once).unwrap();
    assert_eq!(settled[0].outcome_name(), "put_back");
    let Err(stop @ Stop::Diverged { .. }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(&stop.to_string(), why);
    drop(setup);
    let put_backs: i64 = harness
        .sql()
        .query_row("SELECT put_backs FROM candidate", [], |row| row.get(0))
        .unwrap();
    assert_eq!(put_backs, 1, "a landing that diverges is put back, counted");
}

fn leave_one_put_back(harness: &Harness) {
    harness
        .sql()
        .execute(
            "UPDATE candidate SET put_backs = ?1",
            [tracker::DEFAULT_MAX_PUT_BACKS - 1],
        )
        .unwrap();
}

fn opens_the_cache_then_lands(
    desk: &mut lane::Desk<'_, '_>,
    entries: &[lane::Entry],
) -> Vec<lane::Landing> {
    entries
        .iter()
        .map(|entry| {
            desk.land(entry, |cx| {
                let _cache = cx.cache()?;
                cx.workspace_to_land()?;
                Ok(Err(lane::Refusal::Conflict {
                    onto: String::from("a step that should have diverged"),
                }))
            })
        })
        .collect()
}

fn gets_stuck_on_the_build_that_began_it(harness: &Harness, claim: &Claim, lander: lane::Lander) {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let of = lane::LanderOf::Branch;
    let settled = lane::land_queue(&mut setup, lander, &of, Mode::Once).unwrap();
    assert!(
        matches!(settled[0].ended, Err(Stop::Diverged { .. })),
        "{settled:?}"
    );
    drop(setup);
    assert_eq!(harness.unit(claim).state, State::Stuck);
}

#[test]
fn a_landing_that_diverges_at_its_last_put_back_holds_up_a_move_and_then_gets_stuck() {
    let harness = Harness::new();
    let claim = hand_off_then_crash_while_landing(&harness);
    ask_otherwise_at_the_landing_workspace(&harness, &claim);
    leave_one_put_back(&harness);
    let elsewhere = preview_of_the_landing(&harness, next_build(), lane::serial);
    assert_eq!(elsewhere.put_back, Some(lane::PutBack::Uncounted));
    assert!(!elsewhere.holds_up_a_move());
    let preview = preview_of_the_landing(&harness, first_build(), lane::serial);
    assert!(preview.fate.diverges(), "{preview:?}");
    assert!(!preview.session_begun);
    assert_eq!(preview.put_back, Some(lane::PutBack::GetsStuck));
    assert!(preview.holds_up_a_move());
    gets_stuck_on_the_build_that_began_it(&harness, &claim, lane::serial);
}

#[test]
fn a_landing_that_cannot_be_told_holds_up_a_move_when_its_put_back_would_be_counted_as_the_last() {
    let harness = Harness::new();
    let claim = hand_off_then_crash_while_landing(&harness);
    ask_otherwise_at_the_landing_workspace(&harness, &claim);
    let seen_on = |build| {
        let preview = preview_of_the_landing(&harness, build, opens_the_cache_then_lands);
        assert!(
            matches!(preview.fate, lane::Fate::CannotTell { .. }),
            "{preview:?}"
        );
        (preview.put_back, preview.holds_up_a_move())
    };
    assert_eq!(
        seen_on(first_build()),
        (Some(lane::PutBack::Counted), false)
    );
    leave_one_put_back(&harness);
    assert_eq!(
        seen_on(next_build()),
        (Some(lane::PutBack::Uncounted), false)
    );
    assert_eq!(
        seen_on(first_build()),
        (Some(lane::PutBack::GetsStuck), true)
    );
    gets_stuck_on_the_build_that_began_it(&harness, &claim, opens_the_cache_then_lands);
}

#[test]
fn a_recalled_landing_that_diverges_parks_and_holds_up_no_move_even_at_its_last_put_back() {
    let harness = Harness::new();
    let claim = hand_off_then_crash_while_landing(&harness);
    ask_otherwise_at_the_landing_workspace(&harness, &claim);
    leave_one_put_back(&harness);
    harness
        .sql()
        .execute("UPDATE unit SET state = 'recalling'", [])
        .unwrap();
    let preview = preview_of_the_landing(&harness, first_build(), lane::serial);
    assert!(preview.fate.diverges(), "{preview:?}");
    assert_eq!(preview.put_back, None);
    assert!(!preview.holds_up_a_move());
}

#[test]
fn a_landing_put_back_after_its_lander_began_a_session_holds_up_a_move() {
    a_landing_put_back_after_it_began_holds_up_a_move("session");
}

#[test]
fn a_landing_put_back_after_its_lander_began_a_review_holds_up_a_move() {
    a_landing_put_back_after_it_began_holds_up_a_move("review");
}

fn a_landing_put_back_after_it_began_holds_up_a_move(kind: &str) {
    let harness = Harness::new();
    let claim = hand_off_then_crash_while_landing(&harness);
    let seq = ask_otherwise_at_the_landing_workspace(&harness, &claim);
    harness
        .sql()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build) VALUES (?1, ?2, ?3, ?4, '{}', 0, ?5)",
            rusqlite::params![claim.unit.id.0, claim.attempt, seq + 1, kind, first_build().hex()],
        )
        .unwrap();
    let preview = preview_of_the_landing(&harness, next_build(), lane::serial);
    assert!(preview.fate.hands_back(), "{preview:?}");
    assert!(preview.session_begun);
    assert!(preview.holds_up_a_move());
}

#[test]
fn a_lander_that_panics_in_a_preview_stops_there_and_moves_nothing() {
    fn panics(_: &mut lane::Desk<'_, '_>, _: &[lane::Entry]) -> Vec<lane::Landing> {
        std::panic::panic_any(CRASH)
    }
    let harness = Harness::new();
    hand_off_then_crash_while_landing(&harness);
    let preview = preview_of_the_landing(&harness, next_build(), panics);
    assert_eq!(
        preview.fate,
        lane::Fate::Stops {
            why: String::from(lane::LANDING_PREVIEW_PANICKED)
        }
    );
}

#[test]
fn a_check_running_in_a_landing_from_another_build_is_stopped_before_the_landing_tree_goes() {
    let harness = Harness::new();
    harness.check_ends(
        "suite",
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = run_on(&harness, first_build(), fix_and_hand_off, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedOff(_))),
        "{settled:?}"
    );
    quiet_crashes();
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(CRASH);
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.holder = String::from(lane::LANDER_HOLDER);
        lane::land_queue(
            &mut setup,
            lane::serial,
            &lane::LanderOf::Branch,
            Mode::Once,
        )
    }));
    assert!(crashed.is_err(), "the landing was meant to crash");
    harness.clock.clear_on_sleep();
    let suite = starts_of(&harness, "suite")[0].name.clone();
    harness
        .sql()
        .execute(
            "UPDATE effect SET input = json_set(input, '$.commit', ?1) WHERE kind = 'landing_workspace'",
            ["0".repeat(40)],
        )
        .unwrap();
    let tree = lane::landing_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    let seen_at_stop: Arc<Mutex<Vec<bool>>> = Arc::default();
    let seen = Arc::clone(&seen_at_stop);
    let watched = tree.clone();
    harness.os.on_stop(move |_| {
        seen.lock().unwrap().push(watched.is_dir());
        Some(support::ended(os::How::Signaled { signal: 15 }))
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    setup.settings.build = next_build().into();
    let settled = lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        Mode::Once,
    )
    .unwrap();
    drop(setup);
    assert!(
        matches!(settled[0].ended, Err(Stop::FromAnotherBuild { .. })),
        "{settled:?}"
    );
    assert_eq!(harness.os.stops(), vec![suite]);
    assert_eq!(*seen_at_stop.lock().unwrap(), vec![true]);
    assert!(!tree.exists());
    assert_eq!(harness.unit(&claim).state, State::ReadyToLand);
}

#[test]
fn a_unit_an_owners_session_holds_is_handed_back_uncounted_when_another_build_asks_it_otherwise() {
    let harness = Harness::new();
    let id = Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap();
    let claim = harness.take(id);
    let taken = harness.owners_session();
    quiet_crashes();
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(CRASH);
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.taken_by = Some(taken.clone());
        lane::run(&mut setup, fix_and_check, &claim)
    }));
    assert!(crashed.is_err(), "the owner's server was meant to end");
    harness.clock.clear_on_sleep();
    let lane::Handing::Prompt(prompted) = taken.handover.now() else {
        panic!("{:?}", taken.handover.now());
    };
    assert_eq!(prompted.unit.id, id);
    assert_eq!(Some(&prompted.session), taken.ids.session.as_ref());
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.taken_by = Some(taken.clone());
    setup.settings.build = next_build().into();
    let settled = lane::run(&mut setup, fix_with_another_first_step, &claim);
    drop(setup);
    let Err(stop @ Stop::FromAnotherBuild { seq: 1, .. }) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert_eq!(
        settled.settle,
        Settle::Release {
            reason: stop.to_string()
        }
    );
    assert_eq!(harness.unit(&claim).state, State::Queued);
    assert_eq!(not_counted(&harness, &claim), Some(stop.to_string()));
    assert!(starts_of(&harness, "claude").is_empty());
}

fn third_build() -> Build {
    Build::of(b"the build installed after the next")
}

fn waits_then_is_handed_back(harness: &Harness, began: Build, resumed: Build) -> Settled {
    let claim = harness.claim_next("lane");
    harness.plan(SessionPlan::done("hello, world"));
    crashes_on(harness, began, session_then_crash, &claim);
    run_on(harness, resumed, fix_with_another_first_step, &claim)
}

#[test]
fn two_builds_at_work_escalate_even_when_the_attempt_is_already_not_counted_for_another_reason() {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap();
    let first = waits_then_is_handed_back(&harness, first_build(), next_build());
    assert!(matches!(first.settle, Settle::Release { .. }), "{first:?}");
    let claim = harness.claim_next("lane");
    harness.plan(SessionPlan::done("hello, world"));
    crashes_on(&harness, first_build(), session_then_crash, &claim);
    tracker::Runs::new(&mut harness.store())
        .do_not_count(
            claim.unit.id,
            claim.attempt,
            "the run's stop time came",
            harness.clock.now(),
        )
        .unwrap();
    let again = run_on(&harness, next_build(), fix_with_another_first_step, &claim);
    let Settle::Escalate { reason } = &again.settle else {
        panic!("{again:?}");
    };
    assert!(
        reason.contains("Start every lane from one wf build"),
        "{reason}"
    );
    assert_eq!(harness.unit(&claim).state, State::Stuck);
}

#[test]
fn a_build_that_handed_a_unit_back_and_meets_it_again_from_another_build_escalates_naming_both() {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap();
    let first = waits_then_is_handed_back(&harness, first_build(), next_build());
    assert!(matches!(first.settle, Settle::Release { .. }), "{first:?}");
    let again = waits_then_is_handed_back(&harness, first_build(), next_build());
    assert_eq!(again.attempt, 2);
    let Settle::Escalate { reason } = &again.settle else {
        panic!("{again:?}");
    };
    assert_eq!(
        *reason,
        lane::two_builds_at_work(
            again.unit,
            1,
            2,
            &next_build(),
            &format!("wf build {}", first_build())
        )
    );
    assert!(
        reason.contains("Start every lane from one wf build"),
        "{reason}"
    );
    assert_eq!(
        Tracker::new(&mut harness.store())
            .show(again.unit)
            .unwrap()
            .0
            .state,
        State::Stuck
    );
    assert_eq!(
        tracker::not_counted(&harness.sql(), again.unit, 2).unwrap(),
        None
    );
}

#[test]
fn two_rollouts_in_a_row_each_hand_a_waiting_unit_back_and_neither_escalates() {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap();
    let first = waits_then_is_handed_back(&harness, first_build(), next_build());
    let second = waits_then_is_handed_back(&harness, next_build(), third_build());
    for settled in [&first, &second] {
        assert!(
            matches!(settled.settle, Settle::Release { .. }),
            "{settled:?}"
        );
    }
    assert_eq!(second.attempt, 2);
    assert_eq!(
        Tracker::new(&mut harness.store())
            .show(second.unit)
            .unwrap()
            .1
            .last()
            .unwrap()
            .cause,
        tracker::Cause::AnotherBuild
    );
    assert_eq!(
        tracker::handed_back_by(&harness.sql(), second.unit, 2)
            .unwrap()
            .as_deref(),
        Some(third_build().hex())
    );
    assert_eq!(
        Tracker::new(&mut harness.store())
            .show(second.unit)
            .unwrap()
            .0
            .state,
        State::Queued
    );
}

fn swallows_the_hand_back(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let swallowed = cx.gather(&workspace, NOTES, |_| Ok::<_, String>(String::new()));
    assert!(
        matches!(swallowed, Err(Stop::FromAnotherBuild { .. })),
        "{swallowed:?}"
    );
    let again = cx.run(
        &workspace,
        lane::Run {
            name: String::from("after"),
            command: vec![String::from("after")],
            time_limit: SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        },
    );
    assert!(
        matches!(again, Err(Stop::FromAnotherBuild { seq: 1, .. })),
        "{again:?}"
    );
    Ok(Outcome::Finished {
        note: String::from("as if nothing happened"),
    })
}

#[test]
fn a_program_that_swallows_the_hand_back_is_still_handed_back_and_writes_no_step_after_it() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    crashes(&harness, session_then_crash, &claim);
    let rows = effects(&harness).len();
    let settled = run_on(&harness, next_build(), swallows_the_hand_back, &claim);
    assert!(
        matches!(settled.ended, Err(Stop::FromAnotherBuild { seq: 1, .. })),
        "{settled:?}"
    );
    assert!(
        matches!(settled.settle, Settle::Release { .. }),
        "{settled:?}"
    );
    assert_eq!(effects(&harness).len(), rows);
    assert_eq!(harness.unit(&claim).state, State::Queued);
    assert!(not_counted(&harness, &claim).is_some());
    assert!(starts_of(&harness, "after").is_empty());
}

fn ends_with_a_job_that_will_not_stop(ended: fn() -> Stop) -> (Harness, Settled, PathBuf) {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    crash_while_the_session_runs(&harness, &claim);
    let tree = lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    thread_local! {
        static ENDS: std::cell::Cell<Option<fn() -> Stop>> = const { std::cell::Cell::new(None) };
    }
    ENDS.with(|ends| ends.set(Some(ended)));
    fn ends_at_once(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
        Err(ENDS.with(|ends| ends.get().unwrap())())
    }
    let settled = run_on(&harness, first_build(), ends_at_once, &claim);
    assert!(!harness.os.stops().is_empty());
    assert!(
        tree.is_dir(),
        "the tree a job still runs in is left for tidy"
    );
    (harness, settled, tree)
}

#[test]
fn a_job_that_will_not_end_leaves_the_tree_and_not_the_settle_the_stop_chose() {
    let (_, lost, _) = ends_with_a_job_that_will_not_stop(|| Stop::FenceLost {
        why: String::from("another took the issue"),
        cause: tracker::Cause::Named(String::from("claimed elsewhere")),
    });
    assert!(matches!(lost.settle, Settle::Drop { .. }), "{lost:?}");
    assert!(lost.wrote.is_ok(), "{lost:?}");
    let (_, let_go, _) = ends_with_a_job_that_will_not_stop(|| Stop::FenceLetGo {
        why: String::from("the draft was closed"),
    });
    assert!(
        matches!(let_go.settle, Settle::SetAside { .. }),
        "{let_go:?}"
    );
    let (harness, stuck, _) = ends_with_a_job_that_will_not_stop(|| Stop::NoProgram {
        kind: String::from("unit"),
    });
    assert!(matches!(stuck.settle, Settle::Escalate { .. }), "{stuck:?}");
    assert_eq!(
        Tracker::new(&mut harness.store())
            .show(stuck.unit)
            .unwrap()
            .0
            .state,
        State::Stuck
    );
}

#[test]
fn a_landing_taken_again_while_a_check_of_its_last_landing_still_runs_waits_for_it_and_starts_none_beside_it()
 {
    let harness = Harness::new();
    harness.check_ends(
        "suite",
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = run_on(&harness, first_build(), fix_and_hand_off, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedOff(_))),
        "{settled:?}"
    );
    quiet_crashes();
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(CRASH);
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.holder = String::from(lane::LANDER_HOLDER);
        lane::land_queue(
            &mut setup,
            lane::serial,
            &lane::LanderOf::Branch,
            Mode::Once,
        )
    }));
    assert!(crashed.is_err(), "the landing was meant to crash");
    harness.clock.clear_on_sleep();
    let suite = starts_of(&harness, "suite")[0].name.clone();
    harness
        .sql()
        .execute(
            "UPDATE effect SET input = json_set(input, '$.commit', ?1) WHERE kind = 'landing_workspace'",
            ["0".repeat(40)],
        )
        .unwrap();
    let land_once = |build: Build| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.holder = String::from(lane::LANDER_HOLDER);
        setup.settings.build = build.into();
        lane::land_queue(
            &mut setup,
            lane::serial,
            &lane::LanderOf::Branch,
            Mode::Once,
        )
        .unwrap()
    };
    let began = harness.clock.now();
    let put_back = land_once(next_build());
    let one_wait = harness.clock.now().duration_since(began);
    assert!(
        matches!(put_back[0].ended, Err(Stop::FromAnotherBuild { .. })),
        "{put_back:?}"
    );
    let tree = lane::landing_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    assert!(
        tree.is_dir(),
        "the landing tree a check still runs in is kept"
    );
    let landing_rows = || {
        effects(&harness)
            .into_iter()
            .filter(|(_, _, kind, _)| kind == "landing_workspace")
            .count()
    };
    let rows = landing_rows();
    let began = harness.clock.now();
    let refused = land_once(next_build());
    let waited = harness.clock.now().duration_since(began);
    assert!(
        matches!(&refused[0].ended, Err(Stop::Broken(lane::Error::StillRunning { jobs })) if jobs.len() == 1),
        "{refused:?}"
    );
    assert_eq!(landing_rows(), rows, "no landing began beside the check");
    assert_eq!(
        waited, one_wait,
        "a take that found the check still running waits for it once, not again as it settles"
    );
    assert_eq!(starts_of(&harness, "suite").len(), 1);
    harness.os.set(&suite, exited(0));
    harness.check_ends("suite", vec![exited(0)]);
    let landed = land_once(next_build());
    assert!(matches!(landed[0].ended, Ok(Ok(_))), "{landed:?}");
    assert_eq!(harness.unit(&claim).state, State::Done);
}

fn gate_then_gather_then_crash(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let (workspace, _) = fix_and_gate(cx, unit)?.unwrap();
    cx.gather(&workspace, "before", |_| {
        Ok::<_, std::convert::Infallible>(String::from("noted"))
    })?;
    std::panic::panic_any(CRASH);
}

fn gate_then_swallow_then_hand_off(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let (workspace, checked) = fix_and_gate(cx, unit)?.unwrap();
    let swallowed = cx.gather(&workspace, "after", |_| {
        Ok::<_, std::convert::Infallible>(String::from("noted"))
    });
    assert!(
        matches!(swallowed, Err(Stop::FromAnotherBuild { .. })),
        "{swallowed:?}"
    );
    Ok(Outcome::HandedOff(cx.hand_off(
        &workspace,
        checked,
        &support::landing_checks(),
    )?))
}

#[test]
fn a_hand_off_after_a_swallowed_hand_back_is_refused_and_files_no_candidate() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    crashes(&harness, gate_then_gather_then_crash, &claim);
    let settled = run_on(
        &harness,
        next_build(),
        gate_then_swallow_then_hand_off,
        &claim,
    );
    assert!(
        matches!(settled.ended, Err(Stop::FromAnotherBuild { .. })),
        "{settled:?}"
    );
    assert!(
        matches!(settled.settle, Settle::Release { .. }),
        "{settled:?}"
    );
    let candidates: i64 = harness
        .sql()
        .query_row("SELECT COUNT(*) FROM candidate", [], |row| row.get(0))
        .unwrap();
    assert_eq!(candidates, 0);
    assert!(
        support::ref_of(&harness, &lane::candidate_ref(claim.unit.id, claim.attempt)).is_none()
    );
    assert_eq!(harness.unit(&claim).state, State::Queued);
    assert!(not_counted(&harness, &claim).is_some());
}

fn swallows_the_hand_back_while_landing(
    desk: &mut lane::Desk<'_, '_>,
    entries: &[lane::Entry],
) -> Vec<lane::Landing> {
    entries
        .iter()
        .map(|entry| {
            desk.land(entry, |cx| {
                let swallowed = cx.workspace_to_land();
                assert!(
                    matches!(swallowed, Err(Stop::FromAnotherBuild { .. })),
                    "{swallowed:?}"
                );
                Ok(Err(lane::Refusal::Conflict {
                    onto: String::from("as if the work conflicted"),
                }))
            })
        })
        .collect()
}

#[test]
fn a_lander_that_swallows_the_hand_back_is_still_put_back_uncounted_and_writes_no_step_after_it() {
    let harness = Harness::new();
    let claim = hand_off_then_crash_while_landing(&harness);
    ask_otherwise_at_the_landing_workspace(&harness, &claim);
    let rows = effects(&harness).len();
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    setup.settings.build = next_build().into();
    let settled = lane::land_queue(
        &mut setup,
        swallows_the_hand_back_while_landing,
        &lane::LanderOf::Branch,
        Mode::Once,
    )
    .unwrap();
    drop(setup);
    assert!(
        matches!(settled[0].ended, Err(Stop::FromAnotherBuild { .. })),
        "{settled:?}"
    );
    assert_eq!(settled[0].outcome_name(), "put_back");
    assert_eq!(effects(&harness).len(), rows);
    let (put_backs, refusal): (i64, Option<String>) = harness
        .sql()
        .query_row("SELECT put_backs, refusal FROM candidate", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!((put_backs, refusal), (0, None));
    let unit = harness.unit(&claim);
    assert_eq!(unit.state, State::ReadyToLand);
    assert_eq!(unit.refusals, 0);
}

fn waits_on_the_next_unit(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    cx.wait_on(lane::Wait::on([tracker::On::Unit(tracker::UnitId(
        unit.id.0 + 1,
    ))]))?;
    Ok(Outcome::Finished {
        note: String::from("waited"),
    })
}

#[test]
fn a_lane_resumes_a_unit_whose_wait_another_build_wrote_unread_and_hands_it_back_uncounted() {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add("waits", "", "unit", harness.clock.now())
        .unwrap();
    let claim = harness.claim_next("lane");
    Tracker::new(&mut harness.store())
        .add("waited on", "", "parked", harness.clock.now())
        .unwrap();
    harness
        .sql()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build) VALUES (?1, ?2, 0, 'wait', ?3, 0, ?4)",
            rusqlite::params![
                claim.unit.id.0,
                claim.attempt,
                r#"{"on": [{"a shape": "this build does not read"}]}"#,
                next_build().hex()
            ],
        )
        .unwrap();
    Tracker::new(&mut harness.store())
        .suspend(claim.unit.id, claim.attempt, "waits", harness.clock.now())
        .unwrap();
    let mut store = harness.store();
    store.tell_build(&first_build()).unwrap();
    let settled = lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &lane::Programs::new().with("unit", waits_on_the_next_unit),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled.len(), 1, "{settled:?}");
    let Err(stop @ Stop::FromAnotherBuild { seq: 0, .. }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(harness.unit(&claim).state, State::Queued);
    assert_eq!(not_counted(&harness, &claim), Some(stop.to_string()));
}
