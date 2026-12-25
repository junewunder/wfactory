#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Clock, Cx, LaneKind, Mode, Outcome, Programs, Settled, Stop, Took};
use machines::unit::State;
use support::{Harness, first_build, next_build};
use tracker::{HandOff, LabelFilter, Onto, RunId, Runs, Tracker, Unit, UnitId, Up};

const TTL: SignedDuration = SignedDuration::from_mins(30);

fn finishes(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Finished {
        note: String::from("said hello"),
    })
}

fn run_on_the_first_build(harness: &Harness) -> RunId {
    let now = harness.clock.now();
    let mut store = harness.store();
    let mut runs = Runs::new(&mut store);
    let up = Up {
        lanes: Some(1),
        ..Up::default()
    };
    let run = runs.up(&up, now).unwrap().run;
    runs.move_to_build(&run, &first_build(), || now).unwrap();
    run.id
}

fn told_to_move(harness: &Harness) {
    Runs::new(&mut harness.store())
        .onto(Onto {
            build: next_build(),
            replayed: None,
        })
        .up(&Up::default(), harness.clock.now())
        .unwrap();
}

fn queued(harness: &Harness) -> UnitId {
    Tracker::new(&mut harness.store())
        .add("say hello", "", "unit", harness.clock.now())
        .unwrap()
}

fn stands(harness: &Harness, unit: UnitId) -> (State, u32) {
    let (unit, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    (unit.state, unit.attempt)
}

fn works(harness: &Harness, run: RunId, build: os::Build, kind: Option<LaneKind>) -> Vec<Settled> {
    let worker = lane::ClaudeCode::new("opus");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &worker);
    setup.settings.holder = tracker::lane_holder(1);
    setup.settings.run = Some(run);
    setup.settings.build = build.into();
    setup.kind = kind;
    let programs = Programs::new().with("unit", finishes);
    lane::work(&mut setup, &programs, Mode::Once).unwrap()
}

#[test]
fn a_lane_on_the_build_a_run_leaves_claims_nothing_and_one_on_the_other_claims_that_unit() {
    let harness = Harness::new();
    let run = run_on_the_first_build(&harness);
    let unit = queued(&harness);
    told_to_move(&harness);
    assert!(works(&harness, run, first_build(), None).is_empty());
    assert_eq!(stands(&harness, unit), (State::Queued, 0));
    let settled = works(&harness, run, next_build(), None);
    assert_eq!(settled.len(), 1);
    assert_eq!(stands(&harness, unit), (State::Done, 1));
}

#[test]
fn a_lane_that_already_looked_for_work_claims_none_once_up_tells_the_run_to_move() {
    let harness = Harness::new();
    let run = run_on_the_first_build(&harness);
    let unit = queued(&harness);
    let db = harness.db.clone();
    let now = harness.clock.now();
    let told_before_its_claim = LaneKind::new("queue", move |take| {
        let id = uuid::Uuid::from_u128(support::STORE_ID);
        let mut store = store::Store::open(&db, id).unwrap();
        let onto = Onto {
            build: next_build(),
            replayed: None,
        };
        Runs::new(&mut store)
            .onto(onto)
            .up(&Up::default(), now)
            .unwrap();
        let took = take.queued(&LabelFilter::default())?;
        assert!(
            matches!(&took, Took::Nothing(tracker::Wait::RunMoves { to }) if *to == next_build()),
            "{took:?}"
        );
        Ok(took)
    });
    assert!(works(&harness, run, first_build(), Some(told_before_its_claim)).is_empty());
    assert_eq!(stands(&harness, unit), (State::Queued, 0));
    assert_eq!(works(&harness, run, next_build(), None).len(), 1);
}

#[test]
fn a_lane_goes_on_with_the_unit_it_holds_when_its_run_is_told_to_move() {
    let harness = Harness::new();
    let run = run_on_the_first_build(&harness);
    let (held, next) = (queued(&harness), queued(&harness));
    harness.claim_next(&tracker::lane_holder(1));
    told_to_move(&harness);
    assert_eq!(works(&harness, run, first_build(), None).len(), 1);
    assert!(works(&harness, run, first_build(), None).is_empty());
    assert_eq!(stands(&harness, held), (State::Done, 1));
    assert_eq!(stands(&harness, next), (State::Queued, 0));
}

#[test]
fn a_lander_on_the_build_a_run_leaves_takes_no_candidate_and_does_not_call_the_queue_empty() {
    let harness = Harness::new();
    run_on_the_first_build(&harness);
    let unit = queued(&harness);
    let now = harness.clock.now();
    let mut store = harness.store();
    let worker = lane::ClaudeCode::new("opus");
    let every = lane::LanderOf::Branch;
    let mut setup = harness.setup(&mut store, &worker);
    lane::land_queue(&mut setup, lane::serial, &every, Mode::Once).unwrap();
    assert!(setup.watched.found_nothing(), "nothing is handed off yet");
    let mut tracker = Tracker::new(&mut store);
    let claim = tracker.claim("lane-1", TTL, now).unwrap().unwrap();
    let hand_off = HandOff {
        commit: "c".repeat(40),
        base: "b".repeat(40),
        checked: serde_json::json!({}),
        checks: serde_json::json!([]),
        scope: None,
    };
    tracker
        .hand_off(unit, claim.attempt, &hand_off, now)
        .unwrap();
    told_to_move(&harness);
    let mut setup = harness.setup(&mut store, &worker);
    let settled = lane::land_queue(&mut setup, lane::serial, &every, Mode::Once).unwrap();
    assert!(settled.is_empty(), "{settled:?}");
    assert!(
        !setup.watched.found_nothing(),
        "a candidate waits for the lander of the other build"
    );
    assert_eq!(stands(&harness, unit).0, State::ReadyToLand);
}
