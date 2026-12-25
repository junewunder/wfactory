#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{
    Acting, Claim, Error, Grantable, NewQuestion, NewUnit, On, Only, QuestionId, QuestionRef, Run,
    Runs, StopTime, Tracker, UnitId, Up, WaitInput, Waited,
};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_hours(200);

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

fn opened(until: StopTime) -> (tempfile::TempDir, Store, Run) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    let up = Up {
        lanes: Some(1),
        until,
        ..Up::default()
    };
    let run = Runs::new(&mut store).up(&up, at(0)).unwrap().run;
    (dir, store, run)
}

fn add(store: &mut Store, title: &str) -> UnitId {
    let unit = NewUnit {
        title,
        kind: "unit",
        ..NewUnit::default()
    };
    Tracker::new(store).add_unit(&unit, at(1)).unwrap()
}

fn claim(store: &mut Store) -> Claim {
    Tracker::new(store)
        .claim("lane-1", TTL, at(1))
        .unwrap()
        .unwrap()
}

fn waits_on(store: &mut Store, claim: &Claim, on: On) {
    let input = WaitInput {
        on: vec![on],
        wake_on_stalled: false,
        give_up_after: None,
    };
    let change = store.change().unwrap();
    change
        .sql()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 0, ?3, ?4, 0)",
            (
                claim.unit.id.0,
                claim.attempt,
                tracker::WAIT_STEP,
                serde_json::to_string(&input).unwrap(),
            ),
        )
        .unwrap();
    change.commit().unwrap();
    Tracker::new(store)
        .suspend(claim.unit.id, claim.attempt, "waits", at(2))
        .unwrap();
}

fn ask(store: &mut Store) -> On {
    let question = NewQuestion {
        title: "Which colour?",
        ..NewQuestion::default()
    };
    let id: QuestionId = Tracker::new(store)
        .add_question(&question, at(1))
        .unwrap()
        .id;
    On::Question(QuestionRef::Id(id))
}

fn keeper_looks(store: &mut Store, minute: i64) -> Run {
    let mut runs = Runs::new(store);
    let run = runs.open_run().unwrap().unwrap();
    runs.finish_when_due(&run, || at(minute))
        .unwrap()
        .unwrap_or(run)
}

fn finish(store: &mut Store, by: Option<Timestamp>, minute: i64) -> Run {
    Runs::new(store).finish(by, at(minute)).unwrap()
}

#[test]
fn a_unit_that_waits_for_an_answer_is_named_and_does_not_keep_the_run_open() {
    let (_dir, mut store, _) = opened(StopTime::Keep);
    let asks = add(&mut store, "asks");
    let claimed = claim(&mut store);
    let question = ask(&mut store);
    waits_on(&mut store, &claimed, question);
    let works = add(&mut store, "works");
    let working = claim(&mut store);
    let never_started = add(&mut store, "never started");
    let run = finish(&mut store, None, 3);
    let to_finish = Runs::new(&mut store).to_finish(&run, at(3)).unwrap();
    let ids = |units: &[tracker::InFlight]| units.iter().map(|unit| unit.unit).collect::<Vec<_>>();
    assert_eq!(ids(&to_finish.waits_for), [works]);
    assert_eq!(ids(&to_finish.left_waiting), [asks]);
    let on = to_finish.left_waiting[0].on.join(" ");
    assert!(on.contains("answer or withdraw it"), "{on}");
    assert!(!keeper_looks(&mut store, 9000).finished());
    Tracker::new(&mut store)
        .finish(works, working.attempt, "landed", at(9001))
        .unwrap();
    let ended = keeper_looks(&mut store, 9002);
    assert!(ended.finished());
    assert_eq!(ended.until, Some(at(9002)));
    let tracker = Tracker::new(&mut store);
    assert!(
        !tracker.any_waiting_to_finish(&ended, at(9002)).unwrap(),
        "no lane stays up through a grace period for it"
    );
    assert_eq!(
        tracker.claimable(at(9002)).unwrap(),
        [never_started].into(),
        "a unit no lane started stays queued"
    );
}

#[test]
fn a_unit_back_in_the_queue_holds_the_run_until_every_lane_passed_it_over() {
    let (_dir, mut store, run) = opened(StopTime::Keep);
    let started = add(&mut store, "started before");
    let attempt = claim(&mut store).attempt;
    Tracker::new(&mut store)
        .release(started, attempt, "try again", at(2))
        .unwrap();
    finish(&mut store, None, 3);
    assert_eq!(
        Tracker::new(&mut store).claimable_to_finish(at(3)).unwrap(),
        [started].into()
    );
    assert!(!keeper_looks(&mut store, 60).finished());
    let mut runs = Runs::new(&mut store);
    let look = runs.begin_look(at(61)).unwrap();
    runs.found_nothing_to_do(run.id, 1, &look).unwrap();
    assert!(keeper_looks(&mut store, 62).finished());
}

#[test]
fn lanes_still_claim_a_queued_unit_that_one_in_flight_waits_for() {
    let (_dir, mut store, _) = opened(StopTime::Keep);
    add(&mut store, "parent");
    let parent = claim(&mut store);
    let child = add(&mut store, "child");
    add(&mut store, "nobody waits for it");
    waits_on(&mut store, &parent, On::Unit(child));
    finish(&mut store, None, 3);
    assert_eq!(
        Tracker::new(&mut store).claimable_to_finish(at(3)).unwrap(),
        [child].into()
    );
    assert!(!keeper_looks(&mut store, 60).finished());
    let claimed = claim(&mut store);
    assert_eq!(claimed.unit.id, child);
    let question = ask(&mut store);
    waits_on(&mut store, &claimed, question);
    assert!(
        keeper_looks(&mut store, 61).finished(),
        "both now wait for the answer"
    );
}

#[test]
fn up_calls_it_off_and_keeps_the_stop_time_the_run_had() {
    let (_dir, mut store, run) = opened(StopTime::At(at(600)));
    claim_one(&mut store);
    let finishing = finish(&mut store, Some(at(60)), 3);
    assert_eq!(finishing.until, run.until);
    assert_eq!(finishing.finish_is_cut_off_at(), Some(at(60)));
    let overseer = Acting::new("overseer-1", "more to do").unwrap();
    let refused = Runs::new(&mut store)
        .acting(&overseer)
        .up(&Up::default(), at(4))
        .unwrap_err();
    assert!(
        matches!(&refused, Error::NotGranted(refused) if refused.missing == [Grantable::LaterStop]),
        "{refused}"
    );
    let back = Runs::new(&mut store).up(&Up::default(), at(5)).unwrap().run;
    assert_eq!(
        back,
        Run {
            upped_at: at(5),
            ..run
        }
    );
    assert_eq!(keeper_looks(&mut store, 61).until, Some(at(600)));
}

fn claim_one(store: &mut Store) {
    add(store, "works");
    claim(store);
}

#[test]
fn at_the_last_moment_the_run_stops_as_if_down_had_been_run_then() {
    for (until, by, stops) in [
        (StopTime::Keep, 60, 60),
        (StopTime::At(at(600)), 60, 60),
        (StopTime::At(at(50)), 60, 50),
    ] {
        let (_dir, mut store, run) = opened(until);
        claim_one(&mut store);
        finish(&mut store, Some(at(by)), 3);
        assert!(keeper_looks(&mut store, stops - 1).finish.is_some());
        let stopped = keeper_looks(&mut store, stops + 1);
        assert_eq!(
            stopped,
            Run {
                until: Some(at(stops)),
                ..run
            }
        );
        assert_eq!(stopped.grace, tracker::DEFAULT_GRACE);
    }
}

#[test]
fn a_plain_down_stops_a_finishing_run_as_it_stops_any_other() {
    let (_dir, mut store, run) = opened(StopTime::Keep);
    claim_one(&mut store);
    finish(&mut store, None, 3);
    let down = Runs::new(&mut store).down(None, at(4)).unwrap();
    assert_eq!(down, run.downed(None, at(4)));
    let refused = Runs::new(&mut store).finish(None, at(5)).unwrap_err();
    assert!(
        matches!(refused, Error::AlreadyStopping { .. }),
        "{refused}"
    );
}

#[test]
fn an_up_that_waits_for_a_quiet_moment_does_not_undo_it() {
    let (_dir, mut store, run) = opened(StopTime::Keep);
    let mut waited = Waited::default();
    waited.saw(Some(&run), at(1));
    finish(&mut store, None, 3);
    let refused = Runs::new(&mut store)
        .up_after_a_wait(&Up::default(), waited, || at(4))
        .unwrap_err();
    assert!(
        matches!(refused, Error::RunStoppedInTheWait(id) if id == run.id),
        "{refused}"
    );
}

#[test]
fn up_opens_a_run_again_that_finished_and_has_not_closed_yet() {
    for (until, stops) in [
        (StopTime::Keep, None),
        (StopTime::At(at(600)), Some(at(600))),
    ] {
        let (_dir, mut store, run) = opened(StopTime::Keep);
        finish(&mut store, None, 3);
        let finished = keeper_looks(&mut store, 4);
        assert!(finished.finished());
        assert_eq!(finished.ended_at, None);
        let up = Up {
            until,
            ..Up::default()
        };
        let back = Runs::new(&mut store).up(&up, at(5)).unwrap().run;
        assert_eq!(
            back,
            Run {
                upped_at: at(5),
                until: stops,
                ..run
            }
        );
        assert_eq!(keeper_looks(&mut store, 6), back);
    }
}

#[test]
fn no_lane_stays_up_for_a_parent_of_a_child_that_no_lane_of_the_run_takes() {
    let (_dir, mut store, _) = opened(StopTime::Keep);
    let up = Up {
        only: Only::Labels(vec![String::from("a")]),
        ..Up::default()
    };
    Runs::new(&mut store).up(&up, at(0)).unwrap();
    let labels = [String::from("a")];
    let parent = NewUnit {
        title: "parent",
        kind: "unit",
        labels: &labels,
        ..NewUnit::default()
    };
    Tracker::new(&mut store).add_unit(&parent, at(1)).unwrap();
    let parent = claim(&mut store);
    let child = add(&mut store, "child without the label");
    waits_on(&mut store, &parent, On::Unit(child));
    finish(&mut store, None, 3);
    let finished = keeper_looks(&mut store, 4);
    assert!(finished.finished());
    assert!(
        !Tracker::new(&mut store)
            .any_waiting_to_finish(&finished, at(4))
            .unwrap()
    );
}

#[test]
fn no_lane_stays_up_for_a_parent_of_a_child_that_every_lane_passed_over() {
    let (_dir, mut store, run) = opened(StopTime::Keep);
    add(&mut store, "parent");
    let parent = claim(&mut store);
    let child = add(&mut store, "child");
    waits_on(&mut store, &parent, On::Unit(child));
    finish(&mut store, None, 3);
    let mut runs = Runs::new(&mut store);
    let look = runs.begin_look(at(61)).unwrap();
    runs.found_nothing_to_do(run.id, 1, &look).unwrap();
    let finished = keeper_looks(&mut store, 62);
    assert!(finished.finished());
    let still_waited_for = |store: &mut Store, minute| {
        Tracker::new(store)
            .any_waiting_to_finish(&finished, at(minute))
            .unwrap()
    };
    assert!(!still_waited_for(&mut store, 62));
    let unit = NewUnit {
        title: "added after the last look",
        kind: "unit",
        ..NewUnit::default()
    };
    Tracker::new(&mut store).add_unit(&unit, at(63)).unwrap();
    assert!(
        !still_waited_for(&mut store, 64),
        "a run that finished claims nothing more, whatever the lanes saw"
    );
}
