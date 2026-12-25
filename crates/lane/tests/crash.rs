#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use lane::{Outcome, Worker};
use machines::unit::State;
use os::Observed;
use support::{Harness, PanicsOnce, SessionPlan, effects, exited, fix_and_check, starts_of};
use tracker::Claim;

fn crash(harness: &Harness, claim: &Claim, worker: &dyn Worker) {
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        let mut store = harness.store();
        lane::run(&mut harness.setup(&mut store, worker), fix_and_check, claim)
    }));
    assert!(crashed.is_err(), "the run was meant to crash");
}

fn resume(harness: &Harness, claim: &Claim) -> lane::Settled {
    let mut store = harness.store();
    lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_check,
        claim,
    )
}

fn sessions_listed(harness: &Harness, claim: &Claim) -> Vec<lane::StepTaken> {
    let now = lane::Clock::now(&*harness.clock);
    let mut steps = lane::steps_taken(
        &harness.sql(),
        claim.unit.id,
        lane::WhichAttempt::Last,
        None,
        now,
    )
    .unwrap();
    steps.retain(|step| step.kind.as_deref() == Some("session"));
    steps
}

fn panic_on_first_sleep(harness: &Harness) {
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            panic!("the lane died while its session ran");
        }
    });
}

#[test]
fn a_crash_after_the_step_was_written_and_before_its_job_started_launches_exactly_one() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let worker = PanicsOnce {
        inner: harness.worker.clone(),
        armed: AtomicBool::new(true),
    };
    crash(&harness, &claim, &worker);
    assert_eq!(
        effects(&harness),
        vec![
            (1, 0, String::from("workspace"), true),
            (1, 1, String::from("session"), false),
        ]
    );
    assert!(harness.os.starts().is_empty());
    let settled = resume(&harness, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed { .. })),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(harness.unit(&claim).state, State::Done);
}

#[test]
fn a_crash_while_the_job_runs_waits_on_that_job_and_starts_none() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        then: vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::done("hello, world")
    });
    panic_on_first_sleep(&harness);
    crash(&harness, &claim, &harness.worker);
    let session = starts_of(&harness, "claude")[0].clone();
    let os = Arc::clone(&harness.os);
    let sleeps = AtomicU32::new(0);
    let name = session.name.clone();
    harness.clock.on_sleep(move |_| {
        if sleeps.fetch_add(1, Ordering::SeqCst) == 2 {
            os.set(&name, exited(0));
        }
    });
    let (settled, capture) = support::captured(|| resume(&harness, &claim));
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed { .. })),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude"), vec![session]);
    let selected = capture.named("worker.selected");
    assert_eq!(selected.len(), 1);
    assert!(selected[0].contains_key("model"), "{selected:?}");
    assert!(
        !selected[0].contains_key("prompt_bytes"),
        "the resumed lane handed the worker no prompt: {selected:?}"
    );
}

#[test]
fn a_job_that_ended_while_nobody_watched_is_read_on_resume() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        then: vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::done("hello, world")
    });
    panic_on_first_sleep(&harness);
    crash(&harness, &claim, &harness.worker);
    let cut_off = sessions_listed(&harness, &claim);
    assert_eq!(cut_off.len(), 1);
    assert_eq!(cut_off[0].ending(), "unfinished");
    let session = starts_of(&harness, "claude")[0].clone();
    harness.os.set(&session.name, exited(0));
    harness.clock.clear_on_sleep();
    let settled = resume(&harness, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed { .. })),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(starts_of(&harness, "check-greeting").len(), 1);
    let resumed = sessions_listed(&harness, &claim);
    assert_eq!(resumed.len(), 1, "a replay is no second step: {resumed:?}");
    assert_eq!(resumed[0].step, cut_off[0].step);
    assert!(resumed[0].ending().starts_with("done"), "{resumed:?}");
}

#[test]
fn legacy_claude_continuations_follow_the_saved_stream_even_when_the_command_mentions_the_old_id() {
    for resumed in [true, false] {
        let h = Harness::new();
        let claim = h.claim("legacy session");
        let mut store = h.store();
        let mut setup = h.setup(&mut store, &h.worker);
        let mut cx = lane::Cx::new(&mut setup, &claim);
        let tree = cx.workspace().unwrap();
        let first = support::ask("first");
        h.plan(SessionPlan::done("first"));
        let earlier = cx
            .session(&tree, &first)
            .unwrap()
            .session()
            .unwrap()
            .clone();
        let mut next = support::ask("again");
        next.continues = Some(earlier.clone());
        let fresh = lane::fresh_session_id(uuid::Uuid::from_u128(support::STORE_ID), 3);
        let actual = if resumed {
            earlier.id()
        } else {
            fresh.as_str()
        };
        h.plan(SessionPlan {
            output: Some(
                serde_json::json!({"type":"system","subtype":"init","session_id":actual})
                    .to_string(),
            ),
            then: vec![Observed::Running {
                pid: 5,
                memory_in_use: None,
            }],
            ..SessionPlan::done("second")
        });
        panic_on_first_sleep(&h);
        assert!(catch_unwind(AssertUnwindSafe(|| cx.session(&tree, &next))).is_err());
        h.clock.clear_on_sleep();
        let running = &starts_of(&h, "claude")[1];
        assert_eq!(support::arg_after(running, "--resume"), Some(earlier.id()));
        h.os.set(&running.name, exited(0));
        h.sql()
            .execute("UPDATE effect SET session_start=NULL WHERE seq=2", [])
            .unwrap();
        setup.settings.build = support::next_build().into();
        let mut replay = lane::Cx::new(&mut setup, &claim);
        let tree = replay.workspace().unwrap();
        replay.session(&tree, &first).unwrap();
        let result = replay.session(&tree, &next).unwrap();
        assert_eq!(result.session().unwrap().id(), actual);
        assert_eq!(h.os.starts().len(), 2);
    }
}

#[test]
fn a_legacy_script_replays_under_the_same_script_and_refuses_the_claude_parser() {
    let h = Harness::new();
    let claim = h.claim("legacy script");
    let worker = lane::Script {
        command: vec!["claude".into(), "--scripted".into()],
    };
    h.plan(SessionPlan {
        then: vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::done("hello, world")
    });
    panic_on_first_sleep(&h);
    crash(&h, &claim, &worker);
    h.clock.clear_on_sleep();
    h.sql().execute("UPDATE effect SET input=json_remove(input,'$.provider'),session_start=NULL WHERE kind='session'",[]).unwrap();
    h.os.set(&h.os.starts()[0].name, exited(0));
    let mut store = h.store();
    let mut setup = h.setup(&mut store, &h.worker);
    setup.settings.build = support::next_build().into();
    let mut cx = lane::Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    let ask = support::ask(&claim.unit.body);
    assert!(matches!(
        cx.session(&tree, &ask),
        Err(lane::Stop::FromAnotherBuild { .. })
    ));
    setup.worker = &worker;
    for _ in 0..2 {
        let mut cx = lane::Cx::new(&mut setup, &claim);
        let tree = cx.workspace().unwrap();
        assert!(matches!(
            cx.session(&tree, &ask).unwrap(),
            lane::Said::Done { .. }
        ));
    }
    assert_eq!(h.os.starts().len(), 1);
}

#[test]
fn a_custom_default_cannot_claim_a_completed_legacy_claude_step() {
    struct Custom;
    impl Worker for Custom {
        fn command(&self, _: &str, _: &lane::SessionEnv) -> Result<Vec<String>, String> {
            unreachable!()
        }
        fn read(&self, _: &std::path::Path) -> lane::Transcript {
            unreachable!()
        }
    }
    let h = Harness::new();
    let claim = h.claim("old default");
    let mut store = h.store();
    let mut setup = h.setup(&mut store, &h.worker);
    let mut cx = lane::Cx::new(&mut setup, &claim);
    let tree = cx.workspace().unwrap();
    let ask = support::ask("first");
    h.plan(SessionPlan::done("first"));
    cx.session(&tree, &ask).unwrap();
    h.sql()
        .execute(
            "UPDATE effect SET session_start=NULL WHERE kind='session'",
            [],
        )
        .unwrap();
    setup.worker = &Custom;
    setup.settings.build = support::next_build().into();
    let mut replay = lane::Cx::new(&mut setup, &claim);
    let tree = replay.workspace().unwrap();
    assert!(matches!(
        replay.session(&tree, &ask),
        Err(lane::Stop::FromAnotherBuild { .. })
    ));
    assert_eq!(h.os.starts().len(), 1);
}
