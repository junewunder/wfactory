#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use lane::{Check, Clock, Cx, Said, Verdict};
use os::Observed;
use support::{Harness, SessionPlan, ask, exited, run_check, starts_of};
use tracker::Tracker;

const OPEN_CALL: &str = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_long","name":"Bash","input":{"command":"cargo build"}}]}}"#;
const CALL_ANSWERED: &str = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_long","content":"built"}]}}"#;

fn minutes_since(harness: &Harness, start: Timestamp) -> i64 {
    harness.clock.now().duration_since(start).as_mins()
}

fn session(harness: &Harness, asked: &lane::Ask) -> Said {
    let claim = harness.claim("fix the greeting");
    harness.os.on_stop(|_| Some(Observed::Absent));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    cx.session(&workspace, asked).unwrap()
}

fn an_hour_long_ask() -> lane::Ask {
    let mut asked = ask("fix it");
    asked.time_limit = SignedDuration::from_hours(1);
    asked
}

fn stop_notes(harness: &Harness) -> Vec<String> {
    let sql = harness.sql();
    let mut statement = sql
        .prepare("SELECT note FROM transition WHERE machine = 'job' AND event = 'stop'")
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn append(path: &std::path::Path, line: &str) {
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{line}").unwrap();
}

#[test]
fn a_session_silent_for_30_minutes_with_no_call_open_is_stopped_as_silent_and_its_work_kept() {
    let harness = Harness::new();
    harness.plan(SessionPlan {
        writes: vec![(String::from("half.txt"), String::from("half"))],
        ..SessionPlan::ends(vec![Observed::Running {
            pid: 4,
            memory_in_use: None,
        }])
    });
    let start = harness.clock.now();
    let said = session(&harness, &an_hour_long_ask());
    assert_eq!(said, Said::Silent);
    assert_eq!(
        stop_notes(&harness),
        ["it was silent for 30m with no tool call open"]
    );
    let stopped_at = minutes_since(&harness, start);
    assert!((30..=32).contains(&stopped_at), "stopped at {stopped_at}m");
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:half.txt", harness.branch(1))]
        ),
        "half"
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["log", "-1", "--format=%B", &harness.branch(1)]
        ),
        "unit 1: fix the greeting\n\nWork left by attempt 1, whose session ended silent."
    );
}

#[test]
fn an_ask_can_set_how_long_a_silence_is() {
    let harness = Harness::new();
    harness.plan(SessionPlan::ends(vec![Observed::Running {
        pid: 4,
        memory_in_use: None,
    }]));
    let start = harness.clock.now();
    let mut asked = an_hour_long_ask();
    asked.silent_after = Some(SignedDuration::from_mins(5));
    assert_eq!(session(&harness, &asked), Said::Silent);
    assert_eq!(
        stop_notes(&harness),
        ["it was silent for 5m with no tool call open"]
    );
    assert!(minutes_since(&harness, start) <= 7);
}

#[test]
fn a_session_that_keeps_writing_is_not_silent() {
    let harness = Arc::new(Harness::new());
    harness.plan(SessionPlan::ends(vec![Observed::Running {
        pid: 4,
        memory_in_use: None,
    }]));
    let start = harness.clock.now();
    let hooked = Arc::downgrade(&harness);
    harness.clock.on_sleep(move |now| {
        let Some(harness) = hooked.upgrade() else {
            return;
        };
        let minute = now.duration_since(start).as_mins();
        let session = starts_of(&harness, "claude")[0].clone();
        if minute % 20 == 0 {
            append(&session.output, r#"{"type":"assistant","message":{"content":[{"type":"text","text":"still at it"}]}}"#);
        }
        if minute == 50 {
            harness.os.set(&session.name, exited(0));
        }
    });
    let said = session(&harness, &an_hour_long_ask());
    harness.clock.clear_on_sleep();
    assert_eq!(said, Said::Silent);
    assert!(
        stop_notes(&harness).is_empty(),
        "{:?}",
        stop_notes(&harness)
    );
    assert!(minutes_since(&harness, start) >= 50);
}

#[test]
fn a_tool_call_open_for_40_minutes_is_not_silence() {
    let harness = Arc::new(Harness::new());
    harness.plan(SessionPlan::ends(vec![Observed::Running {
        pid: 4,
        memory_in_use: None,
    }]));
    let start = harness.clock.now();
    let hooked = Arc::downgrade(&harness);
    harness.clock.on_sleep(move |now| {
        let Some(harness) = hooked.upgrade() else {
            return;
        };
        let minute = now.duration_since(start).as_mins();
        let session = starts_of(&harness, "claude")[0].clone();
        match minute {
            1 => append(&session.output, OPEN_CALL),
            41 => append(&session.output, CALL_ANSWERED),
            42 => harness.os.set(&session.name, exited(0)),
            _ => {}
        }
    });
    let said = session(&harness, &an_hour_long_ask());
    harness.clock.clear_on_sleep();
    assert_eq!(said, Said::Silent);
    assert!(
        stop_notes(&harness).is_empty(),
        "{:?}",
        stop_notes(&harness)
    );
    assert!(minutes_since(&harness, start) >= 42);
}

#[test]
fn an_hour_suspended_inside_a_10_minute_check_is_not_past_its_limit_and_the_lease_lapses() {
    let harness = Harness::new();
    let mut observed = vec![
        Observed::Running {
            pid: 9,
            memory_in_use: None
        };
        8
    ];
    observed.push(exited(0));
    harness.check_ends("slow", observed);
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.os.on_stop(|_| Some(Observed::Absent));
    let lease_lapsed: Arc<Mutex<Option<bool>>> = Arc::new(Mutex::new(None));
    let sleeps_while_checking = Arc::new(AtomicU32::new(0));
    {
        let os = harness.os.clone();
        let clock = Arc::downgrade(&harness.clock);
        let db = harness.db.clone();
        let lease_lapsed = lease_lapsed.clone();
        let unit = claim.unit.id;
        harness.clock.on_sleep(move |_| {
            let Some(clock) = clock.upgrade() else {
                return;
            };
            let checking = os
                .starts()
                .iter()
                .any(|spec| spec.command.first().map(String::as_str) == Some("slow"));
            if checking && sleeps_while_checking.fetch_add(1, Ordering::SeqCst) == 4 {
                clock.suspend(SignedDuration::from_hours(1));
                let mut store =
                    store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
                let (unit, _) = Tracker::new(&mut store).show(unit).unwrap();
                *lease_lapsed.lock().unwrap() =
                    Some(unit.lease_until.is_some_and(|until| until < clock.now()));
            }
        });
    }
    let start = harness.clock.now();
    let verdict = {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.poll = SignedDuration::from_mins(1);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let Said::Done { candidate, .. } = cx.session(&workspace, &ask("fix it")).unwrap() else {
            panic!("not done");
        };
        let mut slow = run_check("slow", "slow");
        slow.time_limit = SignedDuration::from_mins(10);
        cx.check(&workspace, &candidate, &[Check::Run(slow)])
            .unwrap()
    };
    harness.clock.clear_on_sleep();
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert!(
        stop_notes(&harness).is_empty(),
        "{:?}",
        stop_notes(&harness)
    );
    assert!(minutes_since(&harness, start) > 60);
    assert_eq!(*lease_lapsed.lock().unwrap(), Some(true));
}

#[test]
fn an_hour_suspended_inside_a_10_minute_session_is_not_past_its_limit() {
    let harness = Harness::new();
    let mut observed = vec![
        Observed::Running {
            pid: 4,
            memory_in_use: None
        };
        8
    ];
    observed.push(exited(0));
    harness.plan(SessionPlan::ends(observed));
    let suspended = Arc::new(AtomicU32::new(0));
    {
        let clock = Arc::downgrade(&harness.clock);
        harness.clock.on_sleep(move |_| {
            let Some(clock) = clock.upgrade() else {
                return;
            };
            if suspended.fetch_add(1, Ordering::SeqCst) == 4 {
                clock.suspend(SignedDuration::from_hours(1));
            }
        });
    }
    let said = session(&harness, &ask("fix it"));
    harness.clock.clear_on_sleep();
    assert_eq!(said, Said::Silent);
    assert!(
        stop_notes(&harness).is_empty(),
        "{:?}",
        stop_notes(&harness)
    );
}

#[test]
fn a_worker_that_cannot_tell_its_tool_calls_is_never_stopped_as_silent() {
    let harness = Harness::new();
    let mut observed = vec![
        Observed::Running {
            pid: 4,
            memory_in_use: None
        };
        40
    ];
    observed.push(exited(0));
    harness.check_ends("agent", observed);
    let claim = harness.claim("fix the greeting");
    harness.os.on_stop(|_| Some(Observed::Absent));
    let script = lane::Script {
        command: vec![String::from("agent")],
    };
    let said = {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &script);
        setup.settings.poll = SignedDuration::from_mins(1);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        cx.session(&workspace, &an_hour_long_ask()).unwrap()
    };
    assert_eq!(said, Said::Silent);
    assert!(
        stop_notes(&harness).is_empty(),
        "{:?}",
        stop_notes(&harness)
    );
}
