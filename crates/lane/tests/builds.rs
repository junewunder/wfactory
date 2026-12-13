#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use lane::{Clock, Cx, Mode, Outcome, Program, Settle, Settled, Stop};
use machines::unit::State;
use os::{Build, Observed};
use support::{
    CRASH, GREETING, Harness, SessionPlan, ask, effects, exited, first_build, fix_and_check,
    fix_and_hand_off, git, next_build, outcome_of, quiet_crashes, starts_of,
};
use tracker::{Claim, Tracker, Unit};

fn session_then_crash(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    cx.session(&workspace, &ask(&unit.body))?;
    std::panic::panic_any(CRASH);
}

const LEFT_OUT_AT_THEIR_DEFAULT: [&str; 7] = [
    "memory_needed",
    "slots",
    "may_start",
    "read_first",
    "worker",
    "continues",
    "silent_after",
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
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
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
    setup.settings.build = build;
    lane::run(&mut setup, program, claim)
}

fn crashes(harness: &Harness, program: Program, claim: &Claim) {
    quiet_crashes();
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        run_on(harness, first_build(), program, claim)
    }));
    assert!(crashed.is_err(), "the run was meant to crash");
}

fn crash_while_the_session_runs(harness: &Harness, claim: &Claim) -> os::JobName {
    harness.plan(SessionPlan {
        then: vec![Observed::Running { pid: 5 }],
        ..SessionPlan::done("hello, world")
    });
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(CRASH);
        }
    });
    crashes(harness, fix_and_check, claim);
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
fn a_changed_value_across_builds_is_handed_back_uncounted_at_the_last_allowed_attempt() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    crashes(&harness, session_then_crash, &claim);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.build = next_build();
    setup.settings.max_attempts = 1;
    let settled = lane::run(&mut setup, fix_with_another_prompt, &claim);
    drop(setup);
    let Err(stop @ Stop::FromAnotherBuild { seq: 1, .. }) = &settled.ended else {
        panic!("{settled:?}");
    };
    let said = stop.to_string();
    assert!(
        said.contains(&format!("begun by build {}", first_build())),
        "{said}"
    );
    assert!(
        said.contains(&format!("on build {}", next_build())),
        "{said}"
    );
    assert!(said.contains("Say it warmly."), "{said}");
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
            let settled = run_on(&harness, next_build(), fix_with_another_prompt, &next);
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
    let settled = run_on(&harness, next_build(), fix_with_another_prompt, &claim);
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
    let settled = run_on(&harness, next_build(), fix_with_another_prompt, &next);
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
        lane::land_queue(&mut setup, crashes_after_its_workspace, Mode::Once)
    }));
    assert!(crashed.is_err(), "the landing was meant to crash");
    assert_eq!(harness.unit(&claim).state, State::Landing);
    claim
}

#[test]
fn a_landing_from_another_build_is_put_back_uncounted_and_lands_on_the_next_take() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let claim = hand_off_then_crash_while_landing(&harness);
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
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    setup.settings.build = next_build();
    let settled = lane::land_queue(&mut setup, lane::serial, Mode::UntilEmpty).unwrap();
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

#[test]
fn a_check_running_in_a_landing_from_another_build_is_stopped_before_the_landing_tree_goes() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![Observed::Running { pid: 7 }]);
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
        lane::land_queue(&mut setup, lane::serial, Mode::Once)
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
    setup.settings.build = next_build();
    let settled = lane::land_queue(&mut setup, lane::serial, Mode::Once).unwrap();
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
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.taken_by = Some(taken.clone());
    setup.settings.build = next_build();
    let settled = lane::run(&mut setup, fix_with_another_prompt, &claim);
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
