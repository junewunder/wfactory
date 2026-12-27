#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Mode, Programs};
use lane::{Outcome, Stop};
use machines::unit::State;
use os::Observed;
use store::Store;
use support::{
    Harness, STORE_ID, SessionPlan, TTL, captured, exited, fix_and_check, fix_and_hand_off,
    starts_of,
};
use tracker::{NewQuestion, NewUnit, On, QuestionOption, QuestionRef, Tracker, Unit, UnitId};
use uuid::Uuid;

const IDLE: SignedDuration = SignedDuration::from_mins(7);

fn add(harness: &Harness, title: &str, needs: &[On]) -> UnitId {
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title,
                body: "Make the greeting say hello, world.",
                kind: "unit",
                needs,
                starts_from: None,
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn ask(harness: &Harness, name: &str) -> On {
    Tracker::new(&mut harness.store())
        .add_question(
            &NewQuestion {
                title: "The owner looked",
                name: Some(name),
                ..NewQuestion::default()
            },
            harness.clock.now(),
        )
        .unwrap();
    On::Question(QuestionRef::Name(name.to_owned()))
}

fn work(harness: &Harness, mode: Mode) -> Vec<lane::Settled> {
    let mut store = harness.store();
    lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("unit", fix_and_check),
        mode,
    )
    .unwrap()
}

fn state(harness: &Harness, id: UnitId) -> State {
    Tracker::new(&mut harness.store()).show(id).unwrap().0.state
}

fn open(db: &std::path::Path) -> Store {
    Store::open(db, Uuid::from_u128(STORE_ID)).unwrap()
}

#[test]
fn a_lane_run_once_or_until_empty_stops_when_only_the_owner_can_unblock_the_queue() {
    for mode in [Mode::Once, Mode::UntilEmpty] {
        let harness = Harness::new();
        let question = ask(&harness, "api-review");
        let blocked = add(&harness, "publish the API", &[question]);
        let started = harness.clock.now();
        let (settled, capture) = captured(|| work(&harness, mode));
        assert!(settled.is_empty(), "{mode:?}: {settled:?}");
        assert_eq!(harness.clock.now(), started, "{mode:?} slept");
        let blocked_on_owner = capture.named("lane.blocked_on_owner");
        assert_eq!(blocked_on_owner.len(), 1, "{mode:?}");
        assert!(
            blocked_on_owner[0]["waits"].contains("\"The owner looked\" (q:api-review)"),
            "{blocked_on_owner:?}"
        );
        assert_eq!(state(&harness, blocked), State::Queued);
    }
}

#[test]
fn a_lane_blocked_on_a_colleagues_answer_names_them_and_stops_without_calling_the_owner() {
    for mode in [Mode::Once, Mode::UntilEmpty] {
        let harness = Harness::new();
        let question = ask(&harness, "api-review");
        let blocked = add(&harness, "publish the API", &[question]);
        let mut store = harness.store();
        let id = Tracker::new(&mut store).questions().unwrap()[0].id;
        let now = harness.clock.now();
        tracker::record_question_recipient(&mut store, id, "reviewer", "operator", now).unwrap();
        drop(store);
        let (settled, capture) = captured(|| work(&harness, mode));
        assert!(settled.is_empty());
        assert_eq!(harness.clock.now(), now, "{mode:?} slept");
        assert!(capture.named("lane.blocked_on_owner").is_empty());
        let blocked_logs = capture.named("lane.blocked");
        assert_eq!(blocked_logs.len(), 1, "{mode:?}");
        let waits = &blocked_logs[0]["waits"];
        assert!(
            waits.contains("waits on others: reviewer") && waits.contains("q:api-review"),
            "{waits}"
        );
        assert!(
            !waits.contains("only the owner") && !waits.contains("answer or withdraw"),
            "{waits}"
        );
        assert_eq!(state(&harness, blocked), State::Queued);
    }
}

#[test]
fn a_lane_run_once_or_until_empty_waits_while_another_lane_works_what_the_queue_needs() {
    for mode in [Mode::Once, Mode::UntilEmpty] {
        let harness = Harness::new();
        let needed = add(&harness, "fold the copies", &[]);
        let blocked = add(&harness, "fix the greeting", &[On::Unit(needed)]);
        let other = Tracker::new(&mut harness.store())
            .claim("other", TTL, harness.clock.now())
            .unwrap()
            .unwrap();
        assert_eq!(other.unit.id, needed);
        let _other_lane = lane::hold_name(&harness.state_dir, "other").unwrap();
        let db = harness.db.clone();
        let sleeps = Arc::new(AtomicU32::new(0));
        let counted = sleeps.clone();
        harness.clock.on_sleep(move |now| {
            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                Tracker::new(&mut open(&db))
                    .finish(needed, 1, "the other lane landed it", now)
                    .unwrap();
            }
        });
        harness.plan(SessionPlan::done("hello, world"));
        let started = harness.clock.now();
        let settled = work(&harness, mode);
        harness.clock.clear_on_sleep();
        assert_eq!(settled.len(), 1, "{mode:?}: {settled:?}");
        assert_eq!(settled[0].unit, blocked);
        assert_eq!(state(&harness, blocked), State::Done, "{mode:?}");
        assert_eq!(sleeps.load(Ordering::SeqCst), 1, "{mode:?}");
        assert_eq!(
            harness.clock.now().duration_since(started),
            lane::DEFAULT_POLL,
            "{mode:?} waited one poll"
        );
    }
}

#[test]
fn a_lane_run_forever_idles_on_a_blocked_queue_and_claims_the_moment_the_question_is_answered() {
    let harness = Harness::new();
    let question = ask(&harness, "api-review");
    let blocked = add(&harness, "fix the greeting", &[question]);
    let db = harness.db.clone();
    let slept: Arc<Mutex<Vec<(Timestamp, State)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen = slept.clone();
    harness.clock.on_sleep(move |now| {
        let mut store = open(&db);
        let mut tracker = Tracker::new(&mut store);
        let then = tracker.show(blocked).unwrap().0.state;
        let sleeps = {
            let mut seen = seen.lock().unwrap();
            seen.push((now, then));
            seen.len()
        };
        if sleeps == 1 {
            tracker
                .answer(
                    &QuestionRef::Name(String::from("api-review")),
                    None,
                    "looked at it",
                    now,
                )
                .unwrap();
        } else if tracker.show(blocked).unwrap().0.state == State::Done {
            std::panic::panic_any(support::CRASH);
        }
    });
    harness.plan(SessionPlan::done("hello, world"));
    support::quiet_crashes();
    let started = harness.clock.now();
    let ended = catch_unwind(AssertUnwindSafe(|| {
        work(&harness, Mode::Forever { idle: IDLE })
    }));
    harness.clock.clear_on_sleep();
    assert!(ended.is_err());
    assert_eq!(state(&harness, blocked), State::Done);
    let slept = slept.lock().unwrap();
    assert_eq!(
        (slept[0].0.duration_since(started), slept[0].1),
        (IDLE, State::Queued),
        "the lane idled once on the blocked unit before the question was answered"
    );
}

#[test]
fn a_lander_run_until_empty_stops_when_only_the_owner_can_unblock_the_queue() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let question = ask(&harness, "api-review");
    let first = add(&harness, "fix the greeting", &[]);
    add(&harness, "publish the API", &[question]);
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let settled = lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("unit", fix_and_hand_off),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "handed_off");
    harness
        .clock
        .on_sleep(|_| panic!("the lander waited on a queue only the owner can unblock"));
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    let landed = lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        Mode::UntilEmpty,
    )
    .unwrap();
    harness.clock.clear_on_sleep();
    assert_eq!(landed.len(), 1);
    assert_eq!(landed[0].unit, first);
    assert!(
        lane::nothing_on_its_way(&mut harness.store(), lane::Clock::now(&*harness.clock)).unwrap()
    );
}

fn hears_answers_then_fixes(cx: &mut lane::Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let answers = cx.answers()?;
    tracing::info!(name: "test.answers", answers = ?answers, "test.answers");
    fix_and_check(cx, unit)
}

#[test]
fn a_program_hears_the_same_answers_when_its_run_is_replayed_after_a_crash() {
    let harness = Harness::new();
    let options = [
        "keep=Keep the old API::callers stay as they are"
            .parse::<QuestionOption>()
            .unwrap(),
        "cut=Cut it::every caller moves".parse().unwrap(),
    ];
    Tracker::new(&mut harness.store())
        .add_question(
            &NewQuestion {
                title: "Keep the old API?",
                name: Some("old-api"),
                options: &options,
                ..NewQuestion::default()
            },
            harness.clock.now(),
        )
        .unwrap();
    let unit = add(
        &harness,
        "fix the greeting",
        &[On::Question(QuestionRef::Name(String::from("old-api")))],
    );
    Tracker::new(&mut harness.store())
        .answer(
            &QuestionRef::Name(String::from("old-api")),
            Some("cut"),
            "nobody calls it",
            harness.clock.now(),
        )
        .unwrap();
    let claim = harness.claim_next("lane");
    assert_eq!(claim.unit.id, unit);
    harness.plan(SessionPlan {
        then: vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }],
        ..SessionPlan::done("hello, world")
    });
    let armed = std::sync::atomic::AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(support::CRASH);
        }
    });
    support::quiet_crashes();
    let (crashed, first) = captured(|| {
        catch_unwind(AssertUnwindSafe(|| {
            let mut store = harness.store();
            lane::run(
                &mut harness.setup(&mut store, &harness.worker),
                hears_answers_then_fixes,
                &claim,
            )
        }))
    });
    assert!(
        crashed.is_err(),
        "the run was meant to crash in its session"
    );
    let session = starts_of(&harness, "claude")[0].name.clone();
    let os = Arc::clone(&harness.os);
    let sleeps = AtomicU32::new(0);
    harness.clock.on_sleep(move |_| {
        if sleeps.fetch_add(1, Ordering::SeqCst) == 2 {
            os.set(&session, exited(0));
        }
    });
    let (settled, replayed) = captured(|| {
        let mut store = harness.store();
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            hears_answers_then_fixes,
            &claim,
        )
    });
    harness.clock.clear_on_sleep();
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed { .. })),
        "{settled:?}"
    );
    let heard = |capture: &support::Capture| capture.named("test.answers")[0]["answers"].clone();
    assert!(
        heard(&first).contains("key: \"cut\"") && heard(&first).contains("nobody calls it"),
        "{}",
        heard(&first)
    );
    assert_eq!(heard(&replayed), heard(&first));
}
