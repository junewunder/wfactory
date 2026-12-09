#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Clock, Mode, Outcome, Programs, Stop};
use machines::task::State;
use serde::Deserialize;
use serde_json::json;
use support::{Harness, SessionPlan, TTL, captured, fix_and_check};
use tracker::{LabelFilter, NewTask, Task, TaskId, Tracker};

const IDLE: SignedDuration = SignedDuration::from_mins(7);

fn add(harness: &Harness, title: &str, labels: &[&str]) -> TaskId {
    let labels: Vec<String> = labels.iter().map(|label| (*label).to_owned()).collect();
    Tracker::new(&mut harness.store())
        .add_task(
            &NewTask {
                title,
                body: "Make the greeting say hello, world.",
                kind: "task",
                labels: &labels,
                ..NewTask::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn only(labels: &[&str]) -> LabelFilter {
    LabelFilter {
        only: labels.iter().map(|label| (*label).to_owned()).collect(),
        not: Vec::new(),
    }
}

fn work_with(
    harness: &Harness,
    labels: LabelFilter,
    programs: &Programs,
    mode: Mode,
) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.labels = labels;
    lane::work(&mut setup, programs, mode).unwrap()
}

fn show(harness: &Harness, id: TaskId) -> Task {
    Tracker::new(&mut harness.store()).show(id).unwrap().0
}

#[test]
fn a_lane_with_only_stops_rather_than_claim_when_only_other_labels_are_queued() {
    for mode in [Mode::Once, Mode::UntilEmpty] {
        let harness = Harness::new();
        let plain = add(&harness, "plain", &[]);
        let cpu = add(&harness, "cpu", &["cpu"]);
        harness
            .clock
            .on_sleep(|_| panic!("a lane with only other labels queued waited for them"));
        let started = harness.clock.now();
        let (settled, capture) = captured(|| {
            work_with(
                &harness,
                only(&["gpu"]),
                &Programs::new().with("task", fix_and_check),
                mode,
            )
        });
        harness.clock.clear_on_sleep();
        assert!(settled.is_empty(), "{mode:?}: {settled:?}");
        assert_eq!(harness.clock.now(), started);
        let logged = capture.named("lane.only_other_labels");
        assert_eq!(logged.len(), 1, "{mode:?}");
        assert_eq!(logged[0].get("queued").map(String::as_str), Some("2"));
        assert_eq!(capture.named("lane.blocked_on_owner").len(), 0);
        assert_eq!(show(&harness, plain).state, State::Queued);
        assert_eq!(show(&harness, cpu).state, State::Queued);
    }
}

#[test]
fn a_lane_with_only_run_forever_idles_while_only_other_labels_are_queued() {
    let harness = Harness::new();
    add(&harness, "cpu", &["cpu"]);
    harness
        .clock
        .on_sleep(|_| std::panic::panic_any(support::CRASH));
    support::quiet_crashes();
    let started = harness.clock.now();
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        work_with(
            &harness,
            only(&["gpu"]),
            &Programs::new().with("task", fix_and_check),
            Mode::Forever { idle: IDLE },
        )
    }));
    harness.clock.clear_on_sleep();
    assert!(ended.is_err());
    assert_eq!(harness.clock.now().duration_since(started), IDLE);
}

#[test]
fn a_lane_with_only_claims_its_label_and_leaves_the_rest() {
    let harness = Harness::new();
    let plain = add(&harness, "plain", &[]);
    let gpu = add(&harness, "gpu", &["gpu"]);
    harness.plan(SessionPlan::done("hello, world"));
    let settled = work_with(
        &harness,
        only(&["gpu"]),
        &Programs::new().with("task", fix_and_check),
        Mode::UntilEmpty,
    );
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0].task, gpu);
    assert_eq!(show(&harness, gpu).state, State::Done);
    assert_eq!(show(&harness, plain).state, State::Queued);
}

#[test]
fn a_lane_with_only_never_resumes_a_claim_it_holds_without_the_label() {
    let harness = Harness::new();
    let plain = add(&harness, "plain", &[]);
    let claim = Tracker::new(&mut harness.store())
        .claim("lane", TTL, harness.clock.now())
        .unwrap()
        .unwrap();
    assert_eq!(claim.task.id, plain);
    let _lane = lane::hold_name(&harness.state_dir, "lane").unwrap();
    let (settled, capture) = captured(|| {
        work_with(
            &harness,
            only(&["gpu"]),
            &Programs::new().with("task", fix_and_check),
            Mode::UntilEmpty,
        )
    });
    assert!(settled.is_empty(), "{settled:?}");
    let held = capture.named("lane.holds_outside_labels");
    assert_eq!(held.len(), 1);
    assert_eq!(
        held[0].get("task").map(String::as_str),
        Some(plain.to_string().as_str())
    );
    let task = show(&harness, plain);
    assert_eq!((task.state, task.attempt), (State::Claimed, 1));
}

#[derive(Debug, Deserialize)]
struct Greeting {
    greeting: String,
}

fn reads_its_payload(_cx: &mut lane::Cx<'_>, task: &Task) -> Result<Outcome, Stop> {
    let Greeting { greeting } = task.payload()?;
    Ok(Outcome::HandedBack {
        why: format!("would write {greeting:?}"),
    })
}

fn add_with_payload(harness: &Harness, payload: &serde_json::Value) -> TaskId {
    Tracker::new(&mut harness.store())
        .add_task(
            &NewTask {
                title: "greet",
                kind: "task",
                payload: Some(payload),
                ..NewTask::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

#[test]
fn a_program_reads_its_payload_typed() {
    let harness = Harness::new();
    let id = add_with_payload(&harness, &json!({"greeting": "hello, world"}));
    let settled = work_with(
        &harness,
        LabelFilter::default(),
        &Programs::new().with("task", reads_its_payload),
        Mode::Once,
    );
    assert_eq!(settled[0].outcome_name(), "handed_back");
    let (_, transitions) = Tracker::new(&mut harness.store()).show(id).unwrap();
    assert_eq!(
        transitions.last().unwrap().note,
        "would write \"hello, world\""
    );
}

#[test]
fn a_payload_that_does_not_fit_escalates_the_task_with_the_field_named() {
    let harness = Harness::new();
    let id = add_with_payload(&harness, &json!({"greeting": 7}));
    let settled = work_with(
        &harness,
        LabelFilter::default(),
        &Programs::new().with("task", reads_its_payload),
        Mode::Once,
    );
    assert_eq!(settled[0].outcome_name(), "payload_misfit");
    let (task, transitions) = Tracker::new(&mut harness.store()).show(id).unwrap();
    assert_eq!((task.state, task.attempt), (State::Stuck, 1));
    let note = &transitions.last().unwrap().note;
    assert!(note.contains("greeting"), "{note}");
    assert!(note.contains("Greeting"), "{note}");
}
