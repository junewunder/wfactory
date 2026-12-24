#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Clock, Mode, Outcome, Programs, Stop};
use machines::unit::State;
use serde::Deserialize;
use serde_json::json;
use support::{Harness, SessionPlan, TTL, captured, fix_and_check};
use tracker::{LabelFilter, NewUnit, Tracker, Unit, UnitId};

const IDLE: SignedDuration = SignedDuration::from_mins(7);

fn add(harness: &Harness, title: &str, labels: &[&str]) -> UnitId {
    let labels: Vec<String> = labels.iter().map(|label| (*label).to_owned()).collect();
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title,
                body: "Make the greeting say hello, world.",
                kind: "unit",
                labels: &labels,
                ..NewUnit::default()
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

fn show(harness: &Harness, id: UnitId) -> Unit {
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
                &Programs::new().with("unit", fix_and_check),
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
            &Programs::new().with("unit", fix_and_check),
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
        &Programs::new().with("unit", fix_and_check),
        Mode::UntilEmpty,
    );
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0].unit, gpu);
    assert_eq!(show(&harness, gpu).state, State::Done);
    assert_eq!(show(&harness, plain).state, State::Queued);
}

#[test]
fn a_lane_with_only_hands_back_rather_than_resumes_a_claim_it_holds_without_the_label() {
    let harness = Harness::new();
    let plain = add(&harness, "plain", &[]);
    let claim = Tracker::new(&mut harness.store())
        .claim("lane", TTL, harness.clock.now())
        .unwrap()
        .unwrap();
    assert_eq!(claim.unit.id, plain);
    let _lane = lane::hold_name(&harness.state_dir, "lane").unwrap();
    let (settled, capture) = captured(|| {
        work_with(
            &harness,
            only(&["gpu"]),
            &Programs::new().with("unit", fix_and_check),
            Mode::UntilEmpty,
        )
    });
    assert!(settled.is_empty(), "{settled:?}");
    let handed = capture.named("lane.handed_back_outside_labels");
    assert_eq!(handed.len(), 1);
    assert_eq!(
        handed[0].get("unit").map(String::as_str),
        Some(plain.to_string().as_str())
    );
    assert_eq!(capture.named("lane.only_other_labels").len(), 1);
    let (unit, transitions) = Tracker::new(&mut harness.store()).show(plain).unwrap();
    assert_eq!((unit.state, unit.attempt), (State::Queued, 1));
    assert!(
        transitions
            .last()
            .unwrap()
            .note
            .contains("runs with labels +gpu"),
        "{transitions:?}"
    );
    harness.plan(SessionPlan::done("hello, world"));
    let settled = work_with(
        &harness,
        LabelFilter::default(),
        &Programs::new().with("unit", fix_and_check),
        Mode::UntilEmpty,
    );
    assert_eq!(settled.len(), 1);
    assert_eq!(show(&harness, plain).state, State::Done);
}

#[test]
fn a_lane_with_not_never_claims_or_resumes_a_unit_carrying_the_label() {
    let harness = Harness::new();
    let big = add(&harness, "big", &["big"]);
    let held = Tracker::new(&mut harness.store())
        .claim("lane", TTL, harness.clock.now())
        .unwrap()
        .unwrap();
    assert_eq!(held.unit.id, big);
    let small = add(&harness, "small", &[]);
    let also_big = add(&harness, "also big", &["big", "gpu"]);
    let _lane = lane::hold_name(&harness.state_dir, "lane").unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let settled = work_with(
        &harness,
        LabelFilter {
            only: Vec::new(),
            not: vec![String::from("big")],
        },
        &Programs::new().with("unit", fix_and_check),
        Mode::UntilEmpty,
    );
    assert_eq!(
        settled.iter().map(|one| one.unit).collect::<Vec<_>>(),
        vec![small]
    );
    assert_eq!(show(&harness, big).state, State::Queued);
    assert_eq!(show(&harness, also_big).state, State::Queued);
}

#[derive(Debug, Deserialize)]
struct Greeting {
    greeting: String,
}

fn reads_its_payload(_cx: &mut lane::Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let Greeting { greeting } = unit.payload()?;
    Ok(Outcome::HandedBack {
        why: format!("would write {greeting:?}"),
    })
}

fn add_with_payload(harness: &Harness, payload: &serde_json::Value) -> UnitId {
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title: "greet",
                kind: "unit",
                payload: Some(payload),
                ..NewUnit::default()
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
        &Programs::new().with("unit", reads_its_payload),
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
fn a_payload_that_does_not_fit_escalates_the_unit_with_the_field_named() {
    let harness = Harness::new();
    let id = add_with_payload(&harness, &json!({"greeting": 7}));
    let settled = work_with(
        &harness,
        LabelFilter::default(),
        &Programs::new().with("unit", reads_its_payload),
        Mode::Once,
    );
    assert_eq!(settled[0].outcome_name(), "payload_misfit");
    let (unit, transitions) = Tracker::new(&mut harness.store()).show(id).unwrap();
    assert_eq!((unit.state, unit.attempt), (State::Stuck, 1));
    let note = &transitions.last().unwrap().note;
    assert!(note.contains("greeting"), "{note}");
    assert!(note.contains("Greeting"), "{note}");
}

#[test]
fn a_claim_handed_back_for_its_labels_has_its_jobs_and_tree_tidied_in_the_same_pass() {
    let harness = Harness::new();
    harness.check_ends(
        "sleeper",
        vec![os::Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let plain = add(&harness, "plain", &[]);
    let claim = Tracker::new(&mut harness.store())
        .claim("lane", TTL, harness.clock.now())
        .unwrap()
        .unwrap();
    let mut store = harness.store();
    let tree = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        lane::Cx::new(&mut setup, &claim).workspace().unwrap().path
    };
    let request = jobs::Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("sleeper")],
        dir: tree.clone(),
        env: std::collections::BTreeMap::new(),
        output_dir: harness.state_dir.join("jobs"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: std::time::Duration::from_secs(1),
        time_limit: None,
        tag: Some(format!("t{plain}.a1.s1")),
    };
    std::fs::create_dir_all(&request.output_dir).unwrap();
    jobs::Jobs::new(&mut store, &*harness.os)
        .launch(&request, "lane", harness.clock.now())
        .unwrap();
    drop(store);
    let _lane = lane::hold_name(&harness.state_dir, "lane").unwrap();
    let settled = work_with(
        &harness,
        only(&["gpu"]),
        &Programs::new().with("unit", fix_and_check),
        Mode::UntilEmpty,
    );
    assert!(settled.is_empty(), "{settled:?}");
    assert!(
        !harness.os.stops().is_empty(),
        "the session's job was stopped"
    );
    assert_eq!(show(&harness, plain).state, State::Queued);
}

#[test]
fn a_claim_on_its_last_attempt_handed_back_for_its_labels_is_queued_not_stuck() {
    let harness = Harness::new();
    let plain = add(&harness, "plain", &[]);
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    for attempt in 1..tracker::DEFAULT_MAX_ATTEMPTS {
        tracker
            .claim("lane", TTL, harness.clock.now())
            .unwrap()
            .unwrap();
        tracker
            .release(plain, attempt, "try again", harness.clock.now())
            .unwrap();
    }
    let last = tracker
        .claim("lane", TTL, harness.clock.now())
        .unwrap()
        .unwrap();
    assert_eq!(last.attempt, tracker::DEFAULT_MAX_ATTEMPTS);
    drop(store);
    let _lane = lane::hold_name(&harness.state_dir, "lane").unwrap();
    let settled = work_with(
        &harness,
        only(&["gpu"]),
        &Programs::new().with("unit", fix_and_check),
        Mode::UntilEmpty,
    );
    assert!(settled.is_empty(), "{settled:?}");
    assert_eq!(show(&harness, plain).state, State::Queued);
}
