#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{
    CachedInput, Clock, Cx, MaxTokens, Mode, Outcome, Programs, ReviewAsk, Reviewed, Said, Stop,
};
use machines::unit::State;
use os::Observed;
use support::{
    Harness, SessionPlan, ask, exited, fix_and_check, outcome_of, quiet_crashes, starts_of,
};
use tracker::{Tracker, Unit, UnitId};

const UNIT: UnitId = UnitId(1);
const RUNNING: Observed = Observed::Running {
    pid: 4,
    memory_in_use: None,
};

#[derive(Debug, Clone, Copy, Default)]
struct Allows {
    tokens: Option<MaxTokens>,
    time: Option<SignedDuration>,
}

fn tokens(tokens: u64, cached_input: CachedInput) -> Allows {
    Allows {
        tokens: Some(MaxTokens {
            tokens,
            cached_input,
        }),
        time: None,
    }
}

fn reports(input: u64, cached: u64, output: u64) -> Option<String> {
    let usage = serde_json::json!({
        "input_tokens": input,
        "cache_creation_input_tokens": 0,
        "cache_read_input_tokens": cached,
        "output_tokens": output,
    });
    let line = serde_json::json!({"type": "result", "subtype": "success", "usage": usage});
    Some(format!("{line}\n"))
}

fn fails_having_used(output: Option<String>) -> SessionPlan {
    SessionPlan {
        output,
        ..SessionPlan::ends(vec![exited(1)])
    }
}

fn one_session(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    match outcome_of(cx.session(&workspace, &ask(&unit.body))?) {
        Ok(outcome) => Ok(outcome),
        Err(Said::Done { report, .. }) => Ok(Outcome::Finished { note: report }),
        Err(other) => unreachable!("{other:?}"),
    }
}

fn add(harness: &Harness) {
    let added = Tracker::new(&mut harness.store())
        .add("greet", "Greet.", "unit", harness.clock.now())
        .unwrap();
    assert_eq!(added, UNIT);
}

fn work(
    harness: &Harness,
    allows: Allows,
    mode: Mode,
    program: lane::Program,
) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_attempts = 20;
    setup.settings.max_tokens = allows.tokens;
    setup.settings.max_session_time = allows.time;
    setup.settings.tools_command = Some(vec![String::from("toy"), String::from("mcp")]);
    lane::work(&mut setup, &Programs::new().with("unit", program), mode).unwrap()
}

fn sessions_started(harness: &Harness) -> usize {
    starts_of(harness, "claude").len()
}

fn state(harness: &Harness) -> State {
    Tracker::new(&mut harness.store())
        .show(UNIT)
        .unwrap()
        .0
        .state
}

fn why_stuck(harness: &Harness) -> String {
    let stuck = tracker::stuck_units(harness.store().sql().unwrap()).unwrap();
    assert_eq!(stuck.len(), 1, "{stuck:?}");
    stuck[0].why.clone()
}

fn requeue(harness: &Harness) {
    Tracker::new(&mut harness.store())
        .requeue(UNIT, "try again", harness.clock.now())
        .unwrap();
}

fn ran_in_all(harness: &Harness) -> SignedDuration {
    let ms = harness
        .sql()
        .query_row("SELECT sum(ended_at - launched_at) FROM job", [], |row| {
            row.get(0)
        })
        .unwrap();
    SignedDuration::from_millis(ms)
}

#[test]
fn the_third_session_of_a_unit_over_its_tokens_does_not_start_though_the_log_is_gone() {
    let harness = Harness::new();
    add(&harness);
    let log = harness.state_dir.join("log.db");
    let allows = tokens(1000, CachedInput::Counts);
    for round in 1..=2 {
        for _ in 0..2 {
            harness.plan(fails_having_used(reports(100, 400, 50)));
            let (layer, guard) =
                logdb::open(&log, String::from("lane"), |error| panic!("{error}")).unwrap();
            test_log::captured_by(layer, || work(&harness, allows, Mode::Once, one_session));
            drop(guard);
            let logged = logdb::Reader::open(&log, None)
                .unwrap()
                .query("SELECT 1 FROM event WHERE name = 'session.ended'")
                .unwrap();
            assert_eq!(logged.rows.len(), 1);
            for file in ["log.db", "log.db-wal", "log.db-shm"] {
                let _ = std::fs::remove_file(harness.state_dir.join(file));
            }
            assert!(!log.exists());
        }
        assert_eq!(state(&harness), State::Queued);
        assert_eq!(sessions_started(&harness), 2 * round);
        let settled = work(&harness, allows, Mode::UntilEmpty, one_session);
        assert_eq!(settled[0].outcome_name(), "tokens_used_up");
        assert_eq!(sessions_started(&harness), 2 * round);
        assert_eq!(state(&harness), State::Stuck);
        assert_eq!(
            why_stuck(&harness),
            "the unit has used 1100 tokens, cached input counted, since it was added or last requeued, and its factory allows 1000: split the issue into smaller ones, or requeue the unit to allow 1000 more"
        );
        requeue(&harness);
    }
}

#[test]
fn cached_input_counts_only_when_the_factory_says_so() {
    for (cached_input, started) in [(CachedInput::Counts, 1), (CachedInput::LeftOut, 3)] {
        let harness = Harness::new();
        add(&harness);
        for _ in 0..4 {
            harness.plan(fails_having_used(reports(30, 5000, 20)));
        }
        let allows = tokens(150, cached_input);
        work(&harness, allows, Mode::UntilEmpty, one_session);
        assert_eq!(sessions_started(&harness), started, "{cached_input:?}");
        assert_eq!(state(&harness), State::Stuck);
    }
}

#[test]
fn a_running_session_goes_on_past_the_bound_and_its_unit_is_done() {
    let harness = Harness::new();
    add(&harness);
    harness.plan(SessionPlan {
        output: reports(9000, 9000, 9000),
        then: (0..20).map(|_| RUNNING).chain([exited(0)]).collect(),
        ..SessionPlan::done("hello, world")
    });
    let allows = Allows {
        time: Some(SignedDuration::from_secs(1)),
        ..tokens(10, CachedInput::Counts)
    };
    let settled = work(&harness, allows, Mode::UntilEmpty, one_session);
    assert_eq!(state(&harness), State::Done, "{settled:?}");
    assert!(ran_in_all(&harness) > SignedDuration::from_secs(1));
}

#[test]
fn a_session_past_the_bound_alone_still_gets_its_tools_back() {
    let harness = Harness::new();
    add(&harness);
    let lost = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t0","name":"mcp__wf__submit","input":{}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t0","is_error":true,"content":"Connection closed"}]}}
"#;
    harness.plan(SessionPlan {
        greeting: Some(String::from("hello, world")),
        output: reports(9000, 0, 9000).map(|usage| format!("{lost}{usage}")),
        ..SessionPlan::ends(vec![exited(0)])
    });
    harness.plan(SessionPlan::says(
        lane::Submitted::Done,
        "wrote the greeting",
    ));
    let allows = tokens(10, CachedInput::Counts);
    let settled = work(&harness, allows, Mode::UntilEmpty, fix_and_check);
    assert_eq!(sessions_started(&harness), 2);
    assert_eq!(state(&harness), State::Done, "{settled:?}");
}

#[test]
fn sessions_that_report_no_tokens_are_named_as_unknown_and_time_still_bounds_the_unit() {
    let harness = Harness::new();
    add(&harness);
    for _ in 0..3 {
        harness.plan(SessionPlan {
            output: Some(String::new()),
            ..SessionPlan::ends(vec![RUNNING, RUNNING, RUNNING, exited(1)])
        });
    }
    let bound = tokens(1000, CachedInput::Counts);
    work(&harness, bound, Mode::Once, one_session);
    let ceiling = ran_in_all(&harness) + SignedDuration::from_secs(1);
    let allows = Allows {
        time: Some(ceiling),
        ..bound
    };
    let settled = work(&harness, allows, Mode::UntilEmpty, one_session);
    assert_eq!(settled[1].outcome_name(), "session_time_used_up");
    assert_eq!(sessions_started(&harness), 2);
    let used = SignedDuration::from_secs(ran_in_all(&harness).as_secs());
    assert_eq!(
        why_stuck(&harness),
        format!(
            "the unit's sessions and reviews have run for {used:#} since it was added or last requeued, and its factory allows {ceiling:#} (2 of its sessions and reviews reported no tokens or only a part of them, so what else it used is unknown): split the issue into smaller ones, or requeue the unit to allow {ceiling:#} more"
        )
    );
}

#[test]
fn the_tokens_a_unit_is_known_to_have_used_are_at_least_that_many_when_some_are_unknown() {
    let harness = Harness::new();
    add(&harness);
    harness.plan(fails_having_used(Some(String::new())));
    harness.plan(fails_having_used(reports(700, 0, 300)));
    let allows = tokens(1000, CachedInput::Counts);
    work(&harness, allows, Mode::UntilEmpty, one_session);
    assert_eq!(sessions_started(&harness), 2);
    let why = why_stuck(&harness);
    assert!(
        why.starts_with("the unit has used at least 1000 tokens")
            && why.contains("allows 1000 (1 of its sessions and reviews reported no tokens"),
        "{why}"
    );
}

fn session_then_review(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask("greet"))? else {
        panic!("not done");
    };
    let review = ReviewAsk {
        prompt: String::from("Review it."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    };
    Ok(match cx.review(&workspace, &candidate, &review)? {
        Reviewed::Pass { report } => Outcome::Finished { note: report },
        other => Outcome::HandedBack {
            why: format!("{other:?}"),
        },
    })
}

#[test]
fn a_review_is_refused_as_a_session_is_and_what_it_used_counts() {
    for (ceiling, started) in [(100, 1), (101, 2)] {
        let harness = Harness::new();
        add(&harness);
        harness.plan(SessionPlan {
            output: reports(60, 0, 40),
            ..SessionPlan::done("hello, world")
        });
        harness.plan_review(fails_having_used(reports(1, 0, 0)));
        let allows = tokens(ceiling, CachedInput::Counts);
        work(&harness, allows, Mode::UntilEmpty, session_then_review);
        assert_eq!(sessions_started(&harness), started);
        assert_eq!(state(&harness), State::Stuck);
        let why = why_stuck(&harness);
        assert!(why.contains(&format!("used {ceiling} tokens")), "{why}");
    }
}

#[test]
fn a_session_whose_lane_died_is_counted_once_when_its_step_ends_and_by_its_job_when_it_never_does()
{
    let harness = Harness::new();
    let claim = harness.claim("greet");
    harness.plan(SessionPlan {
        output: reports(60, 0, 40),
        ..SessionPlan::ends(vec![RUNNING, exited(1)])
    });
    let armed = std::sync::atomic::AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            std::panic::panic_any(support::CRASH);
        }
    });
    quiet_crashes();
    let run = || {
        let mut store = harness.store();
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            one_session,
            &claim,
        )
    };
    let used = || tracker::used_since_requeue(&harness.sql(), UNIT).unwrap();
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err());
    assert_eq!(used().input_and_output_tokens, 0);
    assert_eq!(used().sessions_with_tokens_unknown, 1);
    run();
    assert_eq!(used().input_and_output_tokens, 100);
    assert_eq!(used().sessions_with_tokens_unknown, 0);
    assert_eq!(used().ran, ran_in_all(&harness));

    harness
        .sql()
        .execute("DELETE FROM session_used", [])
        .unwrap();
    assert_eq!(used().sessions_with_tokens_unknown, 1);
    assert_eq!(used().ran, ran_in_all(&harness));
    assert!(used().ran.is_positive());
}

#[test]
fn time_the_machine_slept_during_a_session_uses_up_no_session_time() {
    let harness = Harness::new();
    add(&harness);
    let night = SignedDuration::from_hours(8);
    let Observed::Ended(end) = exited(1) else {
        unreachable!("exited is an end");
    };
    let slept = Observed::Ended(os::End {
        asleep: Some(night.unsigned_abs()),
        ..end
    });
    harness.plan(SessionPlan::ends(vec![RUNNING, slept]));
    let clock = std::sync::Arc::downgrade(&harness.clock);
    let awake = std::sync::atomic::AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if awake.swap(false, std::sync::atomic::Ordering::SeqCst) {
            clock.upgrade().unwrap().suspend(night);
        }
    });
    let allows = Allows {
        tokens: None,
        time: Some(SignedDuration::from_hours(2)),
    };
    work(&harness, allows, Mode::Once, one_session);
    let awake = ran_in_all(&harness) - night;
    assert!(
        awake.is_positive() && awake < SignedDuration::from_mins(1),
        "{awake:#}"
    );
    let used = || {
        tracker::used_since_requeue(&harness.sql(), UNIT)
            .unwrap()
            .ran
    };
    assert_eq!(used(), awake, "as the session's step kept it");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = work(&harness, allows, Mode::Once, one_session);
    assert_eq!(state(&harness), State::Done, "{settled:?}");

    harness
        .sql()
        .execute("DELETE FROM session_used", [])
        .unwrap();
    assert_eq!(
        used(),
        ran_in_all(&harness) - night,
        "as the job's ending tells it"
    );
}
