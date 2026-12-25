#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::atomic::{AtomicBool, Ordering};

use jiff::SignedDuration;
use lane::{Clock, Cx, Mode, Outcome, Programs, Settled, Stop};
use machines::unit::{Event, State};
use os::Observed;
use support::crash_points::at_no_point_and_then_every_point;
use support::{
    Harness, SessionPlan, ask, exited, fix_and_check, git, ref_of, remote_head, starts_of,
};
use tracker::{Tracker, Transition, Unit, UnitId};

const WRONG_TRACK: &str = "it is on the wrong track";

fn add(harness: &Harness, title: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add(title, "", "unit", harness.clock.now())
        .unwrap()
}

fn shown(harness: &Harness, id: UnitId) -> (Unit, Vec<Transition>) {
    Tracker::new(&mut harness.store()).show(id).unwrap()
}

fn events(harness: &Harness, id: UnitId) -> Vec<Event> {
    shown(harness, id)
        .1
        .iter()
        .map(|moved| moved.event)
        .collect()
}

fn work_on(harness: &Harness, clock: &dyn Clock, program: lane::Program) -> Vec<Settled> {
    let mut store = harness.store();
    lane::work(
        &mut harness.setup_on(&mut store, &harness.worker, clock),
        &Programs::new().with("unit", program),
        Mode::UntilEmpty,
    )
    .unwrap()
}

fn runs_until_stopped(writes: &str) -> SessionPlan {
    SessionPlan {
        writes: vec![(String::from("draft.txt"), writes.to_owned())],
        ..SessionPlan::ends(vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }])
    }
}

fn gives_up_on_a_lost_session(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session(&workspace, &ask(&unit.body))?;
    Ok(match said {
        lane::Said::Done { .. } => Outcome::Finished {
            note: String::from("written"),
        },
        other => Outcome::Cant {
            why: format!("the session ended {}", other.name()),
        },
    })
}

fn call_off(harness: &Harness, id: UnitId, to: State) -> Unit {
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    let now = harness.clock.now();
    match to {
        State::Dropped => tracker.drop_unit(id, WRONG_TRACK, now).unwrap(),
        State::Queued => tracker.requeue(id, WRONG_TRACK, now).unwrap(),
        _ => tracker.park(id, WRONG_TRACK, now).unwrap(),
    }
}

fn called_off_at_the_first_sleep(harness: &Harness, id: UnitId, to: State) {
    let db = harness.db.clone();
    let clock = harness.clock.clone();
    let armed = AtomicBool::new(true);
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            let mut store =
                store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
            let mut tracker = Tracker::new(&mut store);
            let called = match to {
                State::Dropped => tracker.drop_unit(id, WRONG_TRACK, clock.now()),
                State::Queued => tracker.requeue(id, WRONG_TRACK, clock.now()),
                _ => tracker.park(id, WRONG_TRACK, clock.now()),
            };
            assert!(machines::unit::is_called_off(called.unwrap().state));
        }
    });
}

#[test]
fn a_parked_units_session_is_stopped_its_files_are_kept_and_the_lane_takes_the_next_unit() {
    let harness = Harness::new();
    let (wrong, next) = (add(&harness, "wrong"), add(&harness, "next"));
    harness.plan(runs_until_stopped("half a draft"));
    harness.plan(SessionPlan::done("hello, world"));
    called_off_at_the_first_sleep(&harness, wrong, State::Parked);
    let began = harness.clock.now();
    let settled = work_on(&harness, &*harness.clock, gives_up_on_a_lost_session);
    assert_eq!(settled.len(), 2, "{settled:?}");
    assert!(
        matches!(&settled[0].ended, Err(Stop::CalledOff { why }) if why.contains(WRONG_TRACK)),
        "the program saw a session that failed: {settled:?}"
    );
    assert_eq!(harness.os.stops().len(), 1);
    let (parked, moves) = shown(&harness, wrong);
    assert_eq!((parked.state, parked.attempt), (State::Parked, 1));
    assert_eq!((parked.holder, parked.lease_until), (None, None));
    assert_eq!(
        events(&harness, wrong),
        [Event::Claim, Event::Park, Event::Stop]
    );
    let took = moves[2].at.duration_since(began);
    assert!(took < SignedDuration::from_secs(30), "it took {took:#}");
    assert_eq!(
        git(
            &harness.root,
            &["show", &format!("{}:draft.txt", harness.branch(wrong.0))]
        ),
        "half a draft"
    );
    assert!(!lane::work_tree(&harness.state_dir, wrong, 1).exists());
    assert_eq!(shown(&harness, next).0.state, State::Done);
}

#[test]
fn an_unparked_unit_goes_on_from_its_branch_with_every_attempt_left() {
    let harness = Harness::new();
    let id = add(&harness, "wrong");
    for attempt in 1..=tracker::DEFAULT_MAX_ATTEMPTS + 1 {
        harness.plan(runs_until_stopped(&format!("draft {attempt}")));
        called_off_at_the_first_sleep(&harness, id, State::Parked);
        work_on(&harness, &*harness.clock, gives_up_on_a_lost_session);
        assert_eq!(shown(&harness, id).0.state, State::Parked);
        assert_eq!(
            tracker::counted_attempts(&harness.sql(), id, attempt).unwrap(),
            0
        );
        let now = harness.clock.now();
        Tracker::new(&mut harness.store())
            .unpark(id, "try the other way", now)
            .unwrap();
    }
    let attempt = tracker::DEFAULT_MAX_ATTEMPTS + 2;
    let before = tracker::before_attempt(&harness.sql(), id, attempt).unwrap();
    assert!(
        before
            .owner_said
            .iter()
            .any(|said| said.note == WRONG_TRACK),
        "{before:?}"
    );
    harness.plan(SessionPlan::done("hello, world"));
    let settled = work_on(&harness, &*harness.clock, gives_up_on_a_lost_session);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Finished { .. })),
        "{settled:?}"
    );
    assert_eq!(
        git(
            &harness.root,
            &["show", &format!("{}:draft.txt", harness.branch(id.0))]
        ),
        format!("draft {}", attempt - 1)
    );
}

fn branch_ref(harness: &Harness, id: UnitId) -> Option<String> {
    ref_of(harness, &format!("refs/heads/{}", harness.branch(id.0)))
}

#[test]
fn a_dropped_unit_is_stopped_and_its_files_and_branch_are_gone_after_the_lanes_next_look() {
    let harness = Harness::new();
    let id = add(&harness, "wrong");
    harness.plan(runs_until_stopped("half a draft"));
    called_off_at_the_first_sleep(&harness, id, State::Dropped);
    let settled = work_on(&harness, &*harness.clock, gives_up_on_a_lost_session);
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(harness.os.stops().len(), 1);
    assert_eq!(shown(&harness, id).0.state, State::Dropped);
    assert_eq!(
        events(&harness, id),
        [Event::Claim, Event::Drop, Event::Stop]
    );
    work_on(&harness, &*harness.clock, gives_up_on_a_lost_session);
    assert!(!lane::work_tree(&harness.state_dir, id, 1).exists());
    assert_eq!(branch_ref(&harness, id), None);
}

#[test]
fn a_lane_that_tidies_after_a_gone_one_keeps_a_parked_units_files_and_commits_no_dropped_ones() {
    for (to, kept) in [
        (State::Parked, Some("half a draft")),
        (State::Dropped, None),
    ] {
        let harness = Harness::new();
        let claim = harness.claim("wrong");
        let id = claim.unit.id;
        {
            let mut store = harness.store();
            let mut setup = harness.setup(&mut store, &harness.worker);
            Cx::new(&mut setup, &claim).workspace().unwrap();
        }
        let tree = lane::work_tree(&harness.state_dir, id, 1);
        std::fs::write(tree.join("draft.txt"), "half a draft").unwrap();
        call_off(&harness, id, to);
        harness
            .clock
            .advance(support::TTL + SignedDuration::from_secs(1));
        assert_eq!(harness.expire().len(), 1);
        let (_, log) = support::captured(|| {
            work_on(&harness, &*harness.clock, gives_up_on_a_lost_session);
        });
        assert_eq!(shown(&harness, id).0.state, to);
        assert!(!tree.exists(), "{to}");
        assert_eq!(
            log.named("tidy.kept_left_work").len(),
            usize::from(kept.is_some()),
            "{to}"
        );
        let draft = branch_ref(&harness, id)
            .map(|branch| git(&harness.root, &["show", &format!("{branch}:draft.txt")]));
        assert_eq!(draft.as_deref(), kept, "{to}");
    }
}

#[test]
fn a_called_off_unit_whose_landing_was_recorded_is_done_when_its_lease_lapses() {
    fn lands_and_its_lane_dies(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
        let landed = fix_and_check(cx, unit)?;
        assert!(matches!(landed, Outcome::Landed(_)), "{landed:?}");
        std::panic::panic_any(support::CRASH);
    }
    support::quiet_crashes();
    for to in [State::Parked, State::Dropped, State::Queued] {
        let harness = Harness::new();
        let id = add(&harness, "landed");
        harness.plan(SessionPlan::done("hello, world"));
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            work_on(&harness, &*harness.clock, lands_and_its_lane_dies)
        }));
        assert!(died.is_err());
        assert!(machines::unit::is_called_off(
            call_off(&harness, id, to).state
        ));
        harness
            .clock
            .advance(support::TTL + SignedDuration::from_secs(1));
        assert_eq!(harness.expire().len(), 1);
        let (unit, moves) = shown(&harness, id);
        assert_eq!(unit.state, State::Done, "{to}");
        assert!(
            moves.last().unwrap().note.contains("its work landed"),
            "{moves:?}"
        );
        assert_eq!(tracker::counted_attempts(&harness.sql(), id, 1).unwrap(), 1);
    }
}

#[test]
fn a_unit_whose_program_finishes_as_it_is_called_off_is_done() {
    fn parks_itself_and_finishes(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
        let db = cx.state_dir().join("state.db");
        let mut store = store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        Tracker::new(&mut store)
            .park(unit.id, WRONG_TRACK, support::start())
            .unwrap();
        Ok(Outcome::Finished {
            note: String::from("there was nothing left to do"),
        })
    }
    let harness = Harness::new();
    let id = add(&harness, "nearly done");
    work_on(&harness, &*harness.clock, parks_itself_and_finishes);
    assert_eq!(shown(&harness, id).0.state, State::Done);
    assert_eq!(
        events(&harness, id),
        [Event::Claim, Event::Park, Event::Finish]
    );
    assert_eq!(tracker::counted_attempts(&harness.sql(), id, 1).unwrap(), 1);
}

#[test]
fn a_lane_killed_anywhere_settles_the_called_off_unit_when_it_comes_back() {
    let world = || {
        let harness = Harness::new();
        let id = add(&harness, "wrong");
        harness.plan(SessionPlan {
            then: vec![exited(0)],
            ..SessionPlan::done("hello, world")
        });
        (harness, id)
    };
    let ends = at_no_point_and_then_every_point(
        world,
        |(harness, _), clock| drop(work_on(harness, clock, fix_and_check)),
        |(harness, id), at| {
            if shown(harness, *id).0.state != State::Claimed {
                return None;
            }
            let before = remote_head(harness);
            let landed = before != git(&harness.root, &["rev-parse", "main"]);
            let sessions = starts_of(harness, "claude").len();
            call_off(harness, *id, State::Parked);
            work_on(harness, &*harness.clock, fix_and_check);
            let (unit, _) = shown(harness, *id);
            assert_eq!(remote_head(harness), before, "pushed after {at:?}");
            assert_eq!(starts_of(harness, "claude").len(), sessions, "{at:?}");
            let end = if landed { State::Done } else { State::Parked };
            assert_eq!(
                (unit.state, unit.attempt),
                (end, 1),
                "killed at clock call {at:?}"
            );
            Some(end)
        },
    );
    for end in [State::Parked, State::Done] {
        assert!(ends.contains(&Some(end)), "no crash ended {end}: {ends:?}");
    }
}

#[test]
fn a_called_off_unit_whose_lane_never_comes_back_ends_once_its_lease_lapses() {
    for to in [State::Parked, State::Dropped, State::Queued] {
        let harness = Harness::new();
        let claim = harness.claim("wrong");
        call_off(&harness, claim.unit.id, to);
        assert!(harness.expire().is_empty());
        harness
            .clock
            .advance(support::TTL + SignedDuration::from_secs(1));
        assert_eq!(harness.expire().len(), 1);
        assert_eq!(harness.unit(&claim).state, to);
        assert_eq!(
            tracker::counted_attempts(&harness.sql(), claim.unit.id, 1).unwrap(),
            0
        );
    }
}

fn is_told_what_the_owner_said(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let said: Vec<String> = cx
        .previous_attempt()?
        .into_iter()
        .flat_map(|previous| previous.owner_said)
        .map(|said| said.note)
        .collect();
    let prompt = format!("{}\n{}", unit.title, said.join("\n"));
    Ok(match cx.session(&workspace, &ask(&prompt))? {
        lane::Said::Done { .. } => Outcome::Finished {
            note: String::from("written"),
        },
        other => Outcome::Cant {
            why: format!("the session ended {}", other.name()),
        },
    })
}

#[test]
fn a_unit_requeued_at_work_is_begun_again_at_once_with_the_note_and_the_files() {
    let harness = Harness::new();
    let (older, wrong) = (add(&harness, "older"), add(&harness, "wrong"));
    let now = harness.clock.now();
    Tracker::new(&mut harness.store())
        .prioritize(wrong, 1, now)
        .unwrap();
    harness.plan(runs_until_stopped("half a draft"));
    harness.plan(SessionPlan {
        copies: vec![(String::from("draft.txt"), String::from("whole.txt"))],
        ..SessionPlan::done("hello, world")
    });
    harness.plan(SessionPlan::done("hello, world"));
    let (db, clock) = (harness.db.clone(), harness.clock.clone());
    let armed = AtomicBool::new(true);
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            let mut store =
                store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
            let mut tracker = Tracker::new(&mut store);
            tracker.prioritize(wrong, 0, clock.now()).unwrap();
            let called = tracker.requeue(wrong, WRONG_TRACK, clock.now()).unwrap();
            assert_eq!(called.state, State::Requeueing);
        }
    });
    let settled = work_on(&harness, &*harness.clock, is_told_what_the_owner_said);
    let worked: Vec<(UnitId, u32)> = settled.iter().map(|one| (one.unit, one.attempt)).collect();
    assert_eq!(worked, [(wrong, 1), (wrong, 2), (older, 1)], "{settled:?}");
    assert!(
        matches!(&settled[0].ended, Err(Stop::CalledOff { why }) if why.contains(WRONG_TRACK)),
        "{settled:?}"
    );
    let sessions = starts_of(&harness, "claude");
    assert!(!support::prompt_of(&sessions[0]).contains(WRONG_TRACK));
    assert!(support::prompt_of(&sessions[1]).contains(WRONG_TRACK));
    assert!(!support::prompt_of(&sessions[2]).contains(WRONG_TRACK));
    assert_eq!(
        git(
            &harness.root,
            &["show", &format!("{}:whole.txt", harness.branch(wrong.0))]
        ),
        "half a draft",
        "the second session had the first one's file"
    );
    assert_eq!(
        events(&harness, wrong),
        [
            Event::Claim,
            Event::Requeue,
            Event::Stop,
            Event::Claim,
            Event::Finish
        ]
    );
}

#[test]
fn a_unit_requeued_at_work_as_often_as_it_has_attempts_still_has_them_all() {
    let harness = Harness::new();
    let id = add(&harness, "wrong");
    let times = tracker::DEFAULT_MAX_ATTEMPTS;
    let requeues = std::sync::atomic::AtomicU32::new(0);
    for time in 1..=times {
        harness.plan(runs_until_stopped(&format!("draft {time}")));
    }
    for _ in 1..=times {
        harness.plan(SessionPlan::says(
            lane::Submitted::HandsBack,
            "ran out of road",
        ));
    }
    let (db, clock) = (harness.db.clone(), harness.clock.clone());
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.clock.on_sleep(move |_| {
        let mut store = store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        let mut tracker = Tracker::new(&mut store);
        if requeues.load(Ordering::SeqCst) < times
            && tracker.show(id).unwrap().0.state == State::Claimed
        {
            requeues.fetch_add(1, Ordering::SeqCst);
            tracker.requeue(id, WRONG_TRACK, clock.now()).unwrap();
        }
    });
    fn hands_back(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
        let workspace = cx.workspace()?;
        let said = cx.session(&workspace, &ask(&unit.title))?;
        Ok(Outcome::HandedBack {
            why: format!("the session ended {}", said.name()),
        })
    }
    let settled = work_on(&harness, &*harness.clock, hands_back);
    let called_off = settled
        .iter()
        .filter(|one| matches!(one.ended, Err(Stop::CalledOff { .. })))
        .count();
    assert_eq!(called_off, times as usize, "{settled:?}");
    assert_eq!(
        settled.len(),
        2 * times as usize,
        "each of its attempts was left to it: {settled:?}"
    );
    let (stuck, _) = shown(&harness, id);
    assert_eq!((stuck.state, stuck.attempt), (State::Stuck, 2 * times));
    assert_eq!(
        tracker::counted_attempts(&harness.sql(), id, stuck.attempt).unwrap(),
        times
    );
}
