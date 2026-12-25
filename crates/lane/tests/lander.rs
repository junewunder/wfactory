#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lane::{Clock, LanderSettled, Mode, Programs, Refusal, Settings, candidate_ref};
use machines::unit::{Event, State};
use os::Observed;
use support::{
    GREETING, Harness, SessionPlan, captured, effects, exited, fix_and_hand_off, push_elsewhere,
    ref_of, remote_file, remote_head, starts_of,
};
use tracker::{Tracker, Unit, UnitId};

fn add(harness: &Harness, title: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add(
            title,
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap()
}

fn lane_settings(settings: Settings) -> Settings {
    settings
}

fn work(harness: &Harness, mode: Mode, tune: impl Fn(Settings) -> Settings) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings = tune(setup.settings);
    lane::work(
        &mut setup,
        &Programs::new().with("unit", fix_and_hand_off),
        mode,
    )
    .unwrap()
}

fn hand_off(harness: &Harness, plan: SessionPlan) -> UnitId {
    let id = add(harness, "fix the greeting");
    harness.plan(plan);
    let settled = work(harness, Mode::Once, lane_settings);
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    id
}

fn land_with(
    harness: &Harness,
    mode: Mode,
    tune: impl Fn(Settings) -> Settings,
) -> Vec<LanderSettled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings = tune(Settings {
        holder: String::from(lane::LANDER_HOLDER),
        ..setup.settings
    });
    lane::land_queue(&mut setup, lane::serial, &lane::LanderOf::Branch, mode).unwrap()
}

fn land(harness: &Harness, mode: Mode) -> Vec<LanderSettled> {
    land_with(harness, mode, lane_settings)
}

fn unit(harness: &Harness, id: UnitId) -> Unit {
    Tracker::new(&mut harness.store()).show(id).unwrap().0
}

fn events(harness: &Harness, id: UnitId) -> Vec<Event> {
    Tracker::new(&mut harness.store())
        .show(id)
        .unwrap()
        .1
        .iter()
        .map(|transition| transition.event)
        .collect()
}

fn candidate(harness: &Harness, id: UnitId) -> tracker::Candidate {
    Tracker::new(&mut harness.store())
        .candidates(id)
        .unwrap()
        .pop()
        .unwrap()
}

fn kinds(harness: &Harness) -> Vec<String> {
    effects(harness).into_iter().map(|row| row.2).collect()
}

#[test]
fn the_lander_lands_a_handed_off_candidate_and_clears_its_ref_branch_and_work_tree() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    let (settled, capture) = captured(|| land(&harness, Mode::UntilEmpty));
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].outcome_name(), "landed");
    let done = unit(&harness, id);
    assert_eq!(
        (done.state, done.attempt, done.candidate),
        (State::Done, 1, None)
    );
    assert_eq!(
        events(&harness, id),
        [Event::Claim, Event::HandOff, Event::Take, Event::Land]
    );
    assert_eq!(candidate(&harness, id).landed, Some(remote_head(&harness)));
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
    assert_eq!(
        kinds(&harness),
        [
            "workspace",
            "session",
            "check",
            "landing_workspace",
            "rebase",
            "check",
            "check",
            "push"
        ]
    );
    let seqs: Vec<i64> = effects(&harness).iter().map(|row| row.1).collect();
    assert_eq!(seqs, [0, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(starts_of(&harness, "suite").len(), 1);
    assert!(ref_of(&harness, &candidate_ref(id, 1)).is_none());
    assert!(ref_of(&harness, &format!("refs/heads/{}", harness.branch(1))).is_none());
    assert!(!lane::landing_tree(&harness.state_dir, id, 1).exists());
    let spans = capture.named("landing.ended");
    assert_eq!(spans[0]["outcome"], "landed");
    assert_eq!(spans[0]["candidate"], "1");
}

#[test]
fn a_landing_that_reaches_no_server_waits_longer_each_time_and_counts_as_no_put_back() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    let push_to = |root: &std::path::Path, url: &str| {
        support::git(root, &["remote", "set-url", "--push", "origin", url]);
    };
    let nothing_listens = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    push_to(&harness.root, &format!("http://{nothing_listens}/o/r.git"));
    let back_at = harness.clock.now() + jiff::SignedDuration::from_mins(3);
    let (root, origin) = (harness.root.clone(), harness.origin.display().to_string());
    harness.clock.on_sleep(move |now| {
        if now >= back_at {
            push_to(&root, &origin);
        }
    });
    let settled = land_with(&harness, Mode::UntilEmpty, |settings| Settings {
        max_put_backs: 1,
        ..settings
    });
    let ends: Vec<&str> = settled.iter().map(LanderSettled::outcome_name).collect();
    let (last, put_back) = ends.split_last().unwrap();
    assert_eq!(*last, "landed", "{settled:?}");
    assert!(
        (2..=3).contains(&put_back.len()) && put_back.iter().all(|end| *end == "put_back"),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Done);
}

#[test]
fn a_landing_whose_settle_was_not_written_keeps_its_trees_and_refs_for_the_landing_that_resumes_it()
{
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    harness
        .sql()
        .execute_batch(
            "CREATE TRIGGER refuse_the_settle BEFORE UPDATE OF state ON unit WHEN NEW.state = 'done'
             BEGIN SELECT RAISE(ABORT, 'this test refuses the settle'); END;",
        )
        .unwrap();
    let settled = land(&harness, Mode::Once);
    let not_written = settled[0].wrote.as_ref().unwrap_err().to_string();
    assert!(
        not_written.contains("this test refuses the settle"),
        "{not_written}"
    );
    assert_eq!(unit(&harness, id).state, State::Landing);
    assert!(lane::landing_tree(&harness.state_dir, id, 1).exists());
    assert!(ref_of(&harness, &candidate_ref(id, 1)).is_some());
    assert!(ref_of(&harness, &format!("refs/heads/{}", harness.branch(1))).is_some());
    harness
        .sql()
        .execute_batch("DROP TRIGGER refuse_the_settle")
        .unwrap();
    let resumed = land(&harness, Mode::Once);
    assert_eq!(resumed[0].outcome_name(), "landed", "{resumed:?}");
    assert_eq!(unit(&harness, id).state, State::Done);
    assert!(!lane::landing_tree(&harness.state_dir, id, 1).exists());
}

#[test]
fn what_a_lander_checks_weighs_more_than_a_lanes_session_and_checks_even_when_it_asks_the_branch() {
    for (exit, outcome, checked) in [(0, "landed", 1), (1, "branch_broken", 2)] {
        let harness = Harness::new();
        harness.check_ends("suite", vec![exited(exit)]);
        hand_off(&harness, SessionPlan::done("hello, world"));
        let by_the_lane = harness.os.starts();
        assert!(by_the_lane.len() >= 2, "{by_the_lane:?}");
        assert!(
            by_the_lane.iter().all(|spec| spec.cpu_weight.is_none()),
            "{by_the_lane:?}"
        );
        let settled = land(&harness, Mode::Once);
        assert_eq!(settled[0].outcome_name(), outcome, "{settled:?}");
        let by_the_lander: Vec<Option<u32>> = harness.os.starts()[by_the_lane.len()..]
            .iter()
            .map(|spec| spec.cpu_weight)
            .collect();
        assert_eq!(by_the_lander, vec![Some(400); checked]);
    }
}

#[test]
fn a_landing_check_is_told_the_state_dir_unit_and_attempt_it_checks() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    let settled = land(&harness, Mode::UntilEmpty);
    assert_eq!(settled[0].outcome_name(), "landed");
    let started = &starts_of(&harness, "suite")[0];
    assert!(
        started
            .dir
            .starts_with(harness.state_dir.join(lane::LANDING_DIR))
    );
    assert_eq!(
        (
            started.env.get(lane::WF_STATE_DIR).map(String::as_str),
            started.env.get(lane::WF_UNIT).map(String::as_str),
            started.env.get(lane::WF_ATTEMPT).map(String::as_str),
        ),
        (
            harness.state_dir.to_str(),
            Some(id.to_string().as_str()),
            Some("1"),
        )
    );
}

#[test]
fn a_conflict_is_refused_back_to_the_queue_with_the_reason_and_the_work_kept() {
    let harness = Harness::new();
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    push_elsewhere(&harness.origin, GREETING, "hi there");
    let settled = land(&harness, Mode::Once);
    assert_eq!(settled[0].outcome_name(), "refused");
    let refused = unit(&harness, id);
    assert_eq!(
        (
            refused.state,
            refused.attempt,
            refused.refusals,
            refused.candidate
        ),
        (State::Queued, 1, 1, None)
    );
    let recorded = candidate(&harness, id);
    let refusal: Refusal = serde_json::from_value(recorded.refusal.unwrap()).unwrap();
    assert_eq!(
        refusal,
        Refusal::Conflict {
            onto: remote_head(&harness)
        }
    );
    assert_eq!(
        ref_of(&harness, &candidate_ref(id, 1)),
        Some(recorded.commit.clone())
    );
    assert_eq!(
        ref_of(&harness, &format!("refs/heads/{}", harness.branch(1))),
        Some(recorded.commit)
    );
    assert!(!lane::landing_tree(&harness.state_dir, id, 1).exists());
}

#[test]
fn a_failed_landing_check_is_refused_and_the_last_allowed_refusal_escalates() {
    let harness = Harness::new();
    harness.check_fails_on_the_work_only("suite", 1);
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    let settled = land_with(&harness, Mode::Once, |settings| Settings {
        max_refusals: 1,
        ..settings
    });
    let Ok(Err(Refusal::Failed(findings))) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(findings.check, "suite");
    let stuck = unit(&harness, id);
    assert_eq!((stuck.state, stuck.refusals), (State::Stuck, 1));
    assert_eq!(*events(&harness, id).last().unwrap(), Event::Escalate);
}

#[test]
fn a_check_with_no_verdict_is_put_back_and_retried_then_escalated_without_a_refusal() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(127)]);
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    let settled = land(&harness, Mode::UntilEmpty);
    let outcomes: Vec<&str> = settled.iter().map(LanderSettled::outcome_name).collect();
    assert_eq!(outcomes, ["put_back", "put_back", "put_back"]);
    let stuck = unit(&harness, id);
    assert_eq!(
        (stuck.state, stuck.refusals, stuck.attempt),
        (State::Stuck, 0, 1)
    );
    let recorded = candidate(&harness, id);
    assert_eq!(recorded.put_backs, 3);
    let refusal: Refusal = serde_json::from_value(recorded.refusal.unwrap()).unwrap();
    assert!(
        matches!(&refusal, Refusal::NoVerdict { check, .. } if check == "suite"),
        "{refusal:?}"
    );
    assert_eq!(starts_of(&harness, "suite").len(), 3);
    assert_eq!(
        events(&harness, id)[2..],
        [
            Event::Take,
            Event::PutBack,
            Event::Take,
            Event::PutBack,
            Event::Take,
            Event::Escalate
        ]
    );
}

#[test]
fn the_lander_resumes_a_unit_already_landing_before_taking_a_waiting_one() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let first = hand_off(&harness, support::fixes_and_writes("a.txt"));
    let second = hand_off(&harness, support::fixes_and_writes("b.txt"));
    {
        let mut store = harness.store();
        let mut tracker = Tracker::new(&mut store);
        let now = harness.clock.now();
        let taken = tracker
            .take(now, None, &tracker::LanderTakes::Every)
            .unwrap()
            .unwrap();
        assert_eq!(taken.unit.id, first);
        tracker
            .take(now, None, &tracker::LanderTakes::Every)
            .unwrap()
            .unwrap();
        tracker
            .put_back(first, taken.candidate.id, &serde_json::json!({}), "", now)
            .unwrap();
    }
    let settled = land(&harness, Mode::Once);
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].unit, second);
    assert_eq!(unit(&harness, second).state, State::Done);
    assert_eq!(unit(&harness, first).state, State::ReadyToLand);
}

#[test]
fn a_lanes_tidy_leaves_the_landers_running_check_and_work_tree_alone() {
    let harness = Harness::new();
    harness.check_ends(
        "suite",
        vec![
            Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(0),
        ],
    );
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    let tidied = Arc::new(std::sync::Mutex::new(Vec::new()));
    let busy = Arc::new(AtomicBool::new(false));
    {
        let harness_db = harness.db.clone();
        let os = harness.os.clone();
        let clock = harness.clock.clone();
        let root = harness.root.clone();
        let state_dir = harness.state_dir.clone();
        let tidied = tidied.clone();
        harness.clock.on_sleep(move |_| {
            if busy.swap(true, Ordering::SeqCst) {
                return;
            }
            let mut store =
                store::Store::open(&harness_db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
            let worker = lane::Script {
                command: Vec::new(),
            };
            let mut setup = lane::Setup {
                store: &mut store,
                os: &*os,
                clock: &*clock,
                worker: &worker,
                named_workers: Default::default(),
                repo: lane::Repo::new(&root),
                state_dir: state_dir.clone(),
                settings: Settings::new(
                    "other-lane",
                    Vec::new(),
                    support::first_build(),
                    lane::Gh::on(clock.clone()),
                ),
                passed_env: Default::default(),
                prepare: None,
                watched: lane::Watched::default(),
                between_polls: None,
                kind: None,
                taken_by: None,
                scopes: None,
            };
            tidied.lock().unwrap().push(lane::tidy(&mut setup).unwrap());
            busy.store(false, Ordering::SeqCst);
        });
    }
    let settled = land(&harness, Mode::Once);
    harness.clock.clear_on_sleep();
    assert_eq!(settled[0].outcome_name(), "landed", "{settled:?}");
    assert_eq!(unit(&harness, id).state, State::Done);
    let tidied = tidied.lock().unwrap();
    assert!(!tidied.is_empty());
    assert!(
        tidied
            .iter()
            .all(|one| one.stopped.is_empty() && one.removed.is_empty()),
        "{tidied:?}"
    );
}

#[test]
fn a_lane_facing_a_full_queue_waits_until_the_lander_makes_room() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add(&harness, "a");
    add(&harness, "b");
    harness.plan(support::fixes_and_writes("a.txt"));
    harness.plan(support::fixes_and_writes("b.txt"));
    let landed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let busy = Arc::new(AtomicBool::new(false));
    {
        let db = harness.db.clone();
        let os = harness.os.clone();
        let clock = harness.clock.clone();
        let root = harness.root.clone();
        let state_dir = harness.state_dir.clone();
        let landed = landed.clone();
        harness.clock.on_sleep(move |_| {
            if busy.swap(true, Ordering::SeqCst) {
                return;
            }
            let mut store =
                store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
            let worker = lane::Script {
                command: Vec::new(),
            };
            let mut setup = lane::Setup {
                store: &mut store,
                os: &*os,
                clock: &*clock,
                worker: &worker,
                named_workers: Default::default(),
                repo: lane::Repo::new(&root),
                state_dir: state_dir.clone(),
                settings: Settings::new(
                    lane::LANDER_HOLDER,
                    Vec::new(),
                    support::first_build(),
                    lane::Gh::on(clock.clone()),
                ),
                passed_env: Default::default(),
                prepare: None,
                watched: lane::Watched::default(),
                between_polls: None,
                kind: None,
                taken_by: None,
                scopes: None,
            };
            for one in lane::land_queue(
                &mut setup,
                lane::serial,
                &lane::LanderOf::Branch,
                Mode::Once,
            )
            .unwrap()
            {
                landed.lock().unwrap().push(one.unit);
            }
            busy.store(false, Ordering::SeqCst);
        });
    }
    let (settled, capture) = captured(|| {
        work(&harness, Mode::UntilEmpty, |settings| Settings {
            queue_cap: 1,
            ..settings
        })
    });
    harness.clock.clear_on_sleep();
    assert_eq!(settled.len(), 2);
    assert!(!capture.named("lane.queue_full").is_empty());
    assert_eq!(landed.lock().unwrap()[0], UnitId(1));
    assert_eq!(unit(&harness, UnitId(1)).state, State::Done);
    assert_eq!(unit(&harness, UnitId(2)).state, State::ReadyToLand);
}

fn recall(harness: &Harness, id: UnitId) {
    Tracker::new(&mut harness.store())
        .recall(id, "the owner changed their mind", harness.clock.now())
        .unwrap();
}

fn land_on(harness: &Harness, clock: &dyn Clock) -> Vec<LanderSettled> {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        Mode::Once,
    )
    .unwrap()
}

fn push_row(harness: &Harness) -> Option<bool> {
    harness
        .sql()
        .query_row(
            "SELECT result IS NOT NULL FROM effect WHERE kind = 'push'",
            [],
            |row| row.get(0),
        )
        .ok()
}

fn handed_off_world() -> (Harness, UnitId) {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    (harness, id)
}

fn crashed_lander_where(found: impl Fn(&Harness) -> bool) -> (Harness, UnitId) {
    support::quiet_crashes();
    for k in 0.. {
        let (harness, id) = handed_off_world();
        let crashing = support::PanicAt {
            inner: harness.clock.clone(),
            calls: std::sync::atomic::AtomicU32::new(0),
            at: Some(k),
        };
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            land_on(&harness, &crashing)
        }));
        assert!(
            crashed.is_err(),
            "the lander finished before {k} clock reads"
        );
        if found(&harness) {
            return (harness, id);
        }
    }
    unreachable!()
}

#[test]
fn a_recall_before_the_push_stops_the_landing_and_parks_the_unit_with_its_work() {
    let (harness, id) = handed_off_world();
    let db = harness.db.clone();
    let now = harness.clock.now();
    harness.check_does("suite", move |_| {
        let mut store = store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        Tracker::new(&mut store).recall(UnitId(1), "", now).unwrap();
        vec![exited(0)]
    });
    let before = remote_head(&harness);
    let settled = land(&harness, Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(lane::Stop::Recalled)),
        "{settled:?}"
    );
    assert_eq!(settled[0].outcome_name(), "stopped");
    assert_eq!(remote_head(&harness), before);
    assert_eq!(push_row(&harness), None);
    let parked = unit(&harness, id);
    assert_eq!(
        (parked.state, parked.refusals, parked.candidate),
        (State::Parked, 0, None)
    );
    assert_eq!(
        events(&harness, id)[2..],
        [Event::Take, Event::Recall, Event::Stop]
    );
    let kept = candidate(&harness, id);
    assert_eq!((&kept.refusal, &kept.landed), (&None, &None));
    assert_eq!(ref_of(&harness, &candidate_ref(id, 1)), Some(kept.commit));
    assert!(!lane::landing_tree(&harness.state_dir, id, 1).exists());
    let queued = Tracker::new(&mut harness.store())
        .unpark(id, "", harness.clock.now())
        .unwrap();
    assert_eq!(queued.state, State::Queued);
}

#[test]
fn a_recall_after_the_push_landed_ends_the_unit_done() {
    let (harness, id) = crashed_lander_where(|harness| push_row(harness) == Some(true));
    assert_eq!(unit(&harness, id).state, State::Landing);
    let pushed = remote_head(&harness);
    recall(&harness, id);
    let settled = land(&harness, Mode::Once);
    assert_eq!(settled[0].outcome_name(), "landed", "{settled:?}");
    assert_eq!(unit(&harness, id).state, State::Done);
    assert_eq!(remote_head(&harness), pushed);
    assert_eq!(candidate(&harness, id).landed, Some(pushed));
    assert_eq!(
        events(&harness, id)[2..],
        [Event::Take, Event::Recall, Event::Land]
    );
}

#[test]
fn a_recall_while_a_push_was_in_flight_and_never_ran_does_not_push_it() {
    let (harness, id) = crashed_lander_where(|harness| push_row(harness) == Some(false));
    let before = remote_head(&harness);
    assert_eq!(
        support::git(&harness.origin, &["rev-list", "--count", "main"]),
        "1"
    );
    recall(&harness, id);
    let settled = land(&harness, Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(lane::Stop::Recalled)),
        "{settled:?}"
    );
    assert_eq!(remote_head(&harness), before);
    assert_eq!(unit(&harness, id).state, State::Parked);
}

#[derive(Clone, Copy, PartialEq)]
enum LastCheck {
    OnTheWork,
    OnTheBase,
}

fn recalled_during(harness: &Harness, last: LastCheck, code_on_the_work: i32) {
    let db = harness.db.clone();
    let now = harness.clock.now();
    let base = harness.state_dir.join(lane::BASE_DIR);
    harness.check_does("suite", move |spec| {
        let on = if spec.dir.starts_with(&base) {
            LastCheck::OnTheBase
        } else {
            LastCheck::OnTheWork
        };
        if on == last {
            let mut store =
                store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
            Tracker::new(&mut store).recall(UnitId(1), "", now).unwrap();
        }
        match on {
            LastCheck::OnTheBase => vec![exited(0)],
            LastCheck::OnTheWork => vec![exited(code_on_the_work)],
        }
    });
}

fn assert_parked_with_its_work(harness: &Harness, id: UnitId, settled: &[LanderSettled]) {
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert!(settled[0].wrote.is_ok(), "{settled:?}");
    assert_eq!(settled[0].outcome_name(), "stopped", "{settled:?}");
    let parked = unit(harness, id);
    assert_eq!(
        (parked.state, parked.refusals, parked.candidate),
        (State::Parked, 0, None)
    );
    assert_eq!(*events(harness, id).last().unwrap(), Event::Stop);
    let kept = candidate(harness, id);
    assert_eq!(
        (&kept.refusal, &kept.landed, kept.put_backs),
        (&None, &None, 0)
    );
    assert_eq!(ref_of(harness, &candidate_ref(id, 1)), Some(kept.commit));
    assert!(!lane::landing_tree(&harness.state_dir, id, 1).exists());
}

#[test]
fn a_recall_during_the_last_step_of_a_refused_landing_parks_the_unit_with_its_work() {
    let harness = Harness::new();
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    recalled_during(&harness, LastCheck::OnTheBase, 1);
    let settled = land(&harness, Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Err(Refusal::Failed(_)))),
        "{settled:?}"
    );
    assert_parked_with_its_work(&harness, id, &settled);
    assert!(
        settled[0]
            .note()
            .starts_with("recalled before the landing settled"),
        "{}",
        settled[0].note()
    );
}

#[test]
fn a_recall_during_the_last_step_of_a_put_back_landing_parks_the_unit_with_its_work() {
    let harness = Harness::new();
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    recalled_during(&harness, LastCheck::OnTheWork, 127);
    let settled = land(&harness, Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Err(Refusal::NoVerdict { .. }))),
        "{settled:?}"
    );
    assert_parked_with_its_work(&harness, id, &settled);
}

fn look(cx: &mut lane::Cx<'_>, _unit: &Unit) -> Result<lane::Outcome, lane::Stop> {
    let workspace = cx.workspace()?;
    let previous = cx.previous_refusal()?.map(|previous| {
        serde_json::json!({
            "refusal": previous.refusal.describe(),
            "refusals": previous.refusals,
        })
    });
    Ok(lane::Outcome::HandedBack {
        why: serde_json::json!({ "head": workspace.head, "previous": previous }).to_string(),
    })
}

fn next_attempt_sees(harness: &Harness) -> serde_json::Value {
    let mut store = harness.store();
    let settled = lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("unit", look),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].attempt, 2, "{settled:?}");
    let Ok(lane::Outcome::HandedBack { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    serde_json::from_str(why).unwrap()
}

fn workspace_input(harness: &Harness, attempt: u32) -> serde_json::Value {
    let input: String = harness
        .sql()
        .query_row(
            "SELECT input FROM effect WHERE kind = 'workspace' AND attempt = ?1",
            [attempt],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&input).unwrap()
}

#[test]
fn the_attempt_after_a_refusal_starts_from_the_refused_candidate_and_knows_why() {
    let harness = Harness::new();
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    push_elsewhere(&harness.origin, GREETING, "hi there");
    land(&harness, Mode::Once);
    let refused = candidate(&harness, id);
    support::git(
        &harness.root,
        &["branch", "-f", &harness.branch(1), "origin/main"],
    );
    let seen = next_attempt_sees(&harness);
    assert_eq!(seen["head"], refused.commit.as_str());
    assert_eq!(seen["previous"]["refusals"], 1);
    assert_eq!(
        seen["previous"]["refusal"],
        format!("the work conflicts with {}", remote_head(&harness))
    );
    assert_eq!(
        workspace_input(&harness, 2)["from_candidate"],
        serde_json::json!({ "id": refused.id.0, "attempt": 1, "commit": refused.commit })
    );
    assert!(workspace_input(&harness, 1).get("from_candidate").is_none());
}

#[test]
fn the_attempt_after_a_recall_starts_from_the_recalled_candidate_with_no_refusal() {
    let (harness, id) = handed_off_world();
    let db = harness.db.clone();
    let now = harness.clock.now();
    harness.check_does("suite", move |_| {
        let mut store = store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        Tracker::new(&mut store).recall(UnitId(1), "", now).unwrap();
        vec![exited(0)]
    });
    land(&harness, Mode::Once);
    Tracker::new(&mut harness.store())
        .unpark(id, "", harness.clock.now())
        .unwrap();
    let seen = next_attempt_sees(&harness);
    assert_eq!(seen["head"], candidate(&harness, id).commit.as_str());
    assert!(seen["previous"].is_null());
}

#[test]
fn tidy_deletes_the_refs_and_branches_of_finished_units_and_keeps_a_parked_ones_work() {
    let harness = Harness::new();
    let done = add(&harness, "done");
    let dropped = add(&harness, "dropped");
    let parked = add(&harness, "parked");
    {
        let mut store = harness.store();
        let mut tracker = Tracker::new(&mut store);
        let now = harness.clock.now();
        let claim = tracker.claim("lane", support::TTL, now).unwrap().unwrap();
        tracker
            .finish(claim.unit.id, claim.attempt, "", now)
            .unwrap();
        tracker.drop_unit(dropped, "", now).unwrap();
        tracker.park(parked, "", now).unwrap();
    }
    let tip = remote_head(&harness);
    for id in [done, dropped, parked] {
        support::git(&harness.root, &["update-ref", &candidate_ref(id, 1), &tip]);
        support::git(&harness.root, &["branch", &harness.branch(id.0), &tip]);
    }
    let mut store = harness.store();
    let tidied = lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert_eq!(
        tidied.deleted_refs,
        [
            &format!("refs/heads/{}", harness.branch(1)),
            &format!("refs/heads/{}", harness.branch(2)),
            "refs/wf/candidate/t1.a1",
            "refs/wf/candidate/t2.a1"
        ]
    );
    for id in [done, dropped] {
        assert!(ref_of(&harness, &candidate_ref(id, 1)).is_none());
        assert!(ref_of(&harness, &format!("refs/heads/{}", harness.branch(id.0))).is_none());
    }
    assert_eq!(
        ref_of(&harness, &candidate_ref(parked, 1)),
        Some(tip.clone())
    );
    assert_eq!(
        ref_of(&harness, &format!("refs/heads/{}", harness.branch(3))),
        Some(tip)
    );
}

#[test]
fn one_lander_runs_per_branch() {
    let dir = tempfile::tempdir().unwrap();
    let held = lane::hold_lander(dir.path(), "release/1.0", None).unwrap();
    let refused = lane::hold_lander(dir.path(), "release/1.0", None).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "a lander for branch release/1.0 is already running here"
    );
    let other = lane::hold_lander(dir.path(), "main", None).unwrap();
    assert!(lane::hold_name(dir.path(), "main").is_ok());
    assert!(
        dir.path()
            .join(lane::LANDERS_DIR)
            .join("release%2F1.0.lock")
            .exists()
    );
    drop((held, other));
}

fn base_starts(harness: &Harness) -> usize {
    let base = harness.state_dir.join(lane::BASE_DIR);
    starts_of(harness, "suite")
        .iter()
        .filter(|spec| spec.dir.starts_with(&base))
        .count()
}

fn suite_passes_once(harness: &Harness, file: &'static str) {
    harness.check_does("suite", move |spec| {
        if spec.dir.join(file).exists() {
            vec![exited(0)]
        } else {
            vec![exited(1)]
        }
    });
}

fn three_put_back_on_a_broken_branch(harness: &Harness) -> (Vec<UnitId>, support::Capture) {
    let ids: Vec<UnitId> = ["a.txt", "b.txt", "c.txt"]
        .into_iter()
        .map(|file| hand_off(harness, support::fixes_and_writes(file)))
        .collect();
    let (settled, capture) = captured(|| {
        (0..3)
            .flat_map(|_| land(harness, Mode::Once))
            .collect::<Vec<_>>()
    });
    let outcomes: Vec<&str> = settled.iter().map(LanderSettled::outcome_name).collect();
    assert_eq!(outcomes, ["branch_broken"; 3], "{settled:?}");
    (ids, capture)
}

#[test]
fn on_a_failing_branch_three_candidates_are_put_back_with_nothing_counted_and_none_stuck() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(1)]);
    let (ids, capture) = three_put_back_on_a_broken_branch(&harness);
    let tip = remote_head(&harness);
    for id in &ids {
        let waiting = unit(&harness, *id);
        assert_eq!(
            (waiting.state, waiting.refusals, waiting.attempt),
            (State::ReadyToLand, 0, 1)
        );
        let recorded = candidate(&harness, *id);
        assert_eq!(
            (recorded.put_backs, recorded.refusal, recorded.broken_base),
            (0, None, Some(tip.clone()))
        );
        assert_eq!(events(&harness, *id)[2..], [Event::Take, Event::PutBack]);
    }
    assert_eq!(
        base_starts(&harness),
        1,
        "the branch is measured once, then read back"
    );
    let broken = capture.named("branch.broken");
    assert_eq!(broken.len(), 1, "{broken:?}");
    assert_eq!(
        (broken[0]["check"].as_str(), broken[0]["commit"].as_str()),
        ("suite", tip.as_str())
    );
    let again = land(&harness, Mode::UntilEmpty);
    assert!(
        again.is_empty(),
        "a candidate is not taken again on the tip it failed on, and a lander run until empty stops: {again:?}"
    );
    assert_eq!(starts_of(&harness, "suite").len(), 4);
}

#[test]
fn a_candidate_put_back_on_a_broken_tip_is_tried_again_once_the_tip_moves() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(1)]);
    let id = hand_off(&harness, support::fixes_and_writes("a.txt"));
    let first = land(&harness, Mode::Once);
    assert_eq!(first[0].outcome_name(), "branch_broken");
    assert!(land(&harness, Mode::Once).is_empty());
    push_elsewhere(&harness.origin, "other.txt", "moved");
    let (second, capture) = captured(|| land(&harness, Mode::Once));
    assert_eq!(second[0].outcome_name(), "branch_broken", "{second:?}");
    let moved = remote_head(&harness);
    assert_eq!(candidate(&harness, id).broken_base, Some(moved.clone()));
    let broken = capture.named("branch.broken");
    assert_eq!(broken.len(), 1, "a new broken tip is logged: {broken:?}");
    assert_eq!(broken[0]["commit"], moved);
}

#[test]
fn a_fix_lands_on_a_broken_branch_and_the_candidates_put_back_land_after_it() {
    let harness = Harness::new();
    suite_passes_once(&harness, "fix.txt");
    let (ids, _) = three_put_back_on_a_broken_branch(&harness);
    let fix = hand_off(&harness, support::fixes_and_writes("fix.txt"));
    let (landed, capture) = captured(|| land(&harness, Mode::Once));
    assert_eq!(landed.len(), 1);
    assert_eq!(landed[0].unit, fix, "only the fix is new to this tip");
    assert_eq!(landed[0].outcome_name(), "landed", "{landed:?}");
    let mended = capture.named("branch.mended");
    assert_eq!(mended.len(), 1, "{mended:?}");
    assert_eq!(mended[0]["commit"], remote_head(&harness));
    let rest = land(&harness, Mode::UntilEmpty);
    let outcomes: Vec<&str> = rest.iter().map(LanderSettled::outcome_name).collect();
    assert_eq!(outcomes, ["landed"; 3], "{rest:?}");
    for id in ids.iter().chain([&fix]) {
        let done = unit(&harness, *id);
        assert_eq!((done.state, done.refusals), (State::Done, 0));
    }
    for file in ["a.txt", "b.txt", "c.txt", "fix.txt"] {
        assert_eq!(remote_file(&harness, file), file);
    }
}

#[test]
fn a_failing_landing_check_with_a_passing_base_is_measured_there_once_then_read_back() {
    let harness = Harness::new();
    harness.check_fails_on_the_work_only("suite", 1);
    let first = hand_off(&harness, support::fixes_and_writes("a.txt"));
    let second = hand_off(&harness, support::fixes_and_writes("b.txt"));
    let settled: Vec<LanderSettled> = (0..2).flat_map(|_| land(&harness, Mode::Once)).collect();
    let outcomes: Vec<&str> = settled.iter().map(LanderSettled::outcome_name).collect();
    assert_eq!(outcomes, ["refused", "refused"]);
    for id in [first, second] {
        let refused = unit(&harness, id);
        assert_eq!((refused.state, refused.refusals), (State::Queued, 1));
        assert_eq!(candidate(&harness, id).broken_base, None);
    }
    assert_eq!(base_starts(&harness), 1);
    assert!(!lane::base_tree(&harness.state_dir, first, 1).exists());
}

fn crashed_lander_after_measuring_the_base() -> Harness {
    support::quiet_crashes();
    for k in 0.. {
        let harness = Harness::new();
        harness.check_ends("suite", vec![exited(1)]);
        hand_off(&harness, SessionPlan::done("hello, world"));
        let crashing = support::PanicAt {
            inner: harness.clock.clone(),
            calls: std::sync::atomic::AtomicU32::new(0),
            at: Some(k),
        };
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            land_on(&harness, &crashing)
        }));
        assert!(
            crashed.is_err(),
            "the lander finished before {k} clock reads"
        );
        let measured = effects(&harness)
            .iter()
            .rev()
            .find(|row| row.2 == "check")
            .is_some_and(|row| row.3)
            && base_starts(&harness) == 1;
        if measured && unit(&harness, UnitId(1)).state == State::Landing {
            return harness;
        }
    }
    unreachable!()
}

#[test]
fn a_crash_between_measuring_the_base_and_deciding_replays_to_the_same_decision() {
    let harness = crashed_lander_after_measuring_the_base();
    let settled = land(&harness, Mode::Once);
    assert_eq!(settled[0].outcome_name(), "branch_broken", "{settled:?}");
    assert_eq!(base_starts(&harness), 1, "the base is not measured again");
    let waiting = unit(&harness, UnitId(1));
    assert_eq!((waiting.state, waiting.refusals), (State::ReadyToLand, 0));
    assert_eq!(
        candidate(&harness, UnitId(1)).broken_base,
        Some(remote_head(&harness))
    );
    assert!(!lane::base_tree(&harness.state_dir, UnitId(1), 1).exists());
}

const REVIEW_FINDINGS: &str = "greeting.txt says hello, world but the unit wants a capital H";

fn reviews_then_lands(
    desk: &mut lane::Desk<'_, '_>,
    entries: &[lane::Entry],
) -> Vec<lane::Landing> {
    review_with(desk, entries, None)
}

fn review_with(
    desk: &mut lane::Desk<'_, '_>,
    entries: &[lane::Entry],
    worker: Option<lane::WorkerChoice>,
) -> Vec<lane::Landing> {
    entries
        .iter()
        .map(|entry| {
            desk.land(entry, |cx| {
                let workspace = cx.workspace_to_land()?;
                let ask = lane::ReviewAsk {
                    prompt: String::from("Review the greeting change before it lands."),
                    read_first: Vec::new(),
                    time_limit: jiff::SignedDuration::from_mins(10),
                    worker: worker.clone(),
                    asks_what_else: false,
                    another_approach: None,
                };
                match cx.review(&workspace, &entry.as_candidate(), &ask)? {
                    lane::Reviewed::Pass { .. } => {
                        cx.land(&workspace, entry.checked.clone(), &entry.checks)
                    }
                    lane::Reviewed::Fix { findings } => Ok(Err(Refusal::Failed(lane::Findings {
                        check: String::from("review"),
                        exit: None,
                        why: findings,
                        what_failed: None,
                        output_tail: String::new(),
                    }))),
                    lane::Reviewed::AnotherApproach { why } | lane::Reviewed::NoVerdict { why } => {
                        Ok(Err(Refusal::NoVerdict {
                            check: String::from("review"),
                            why,
                        }))
                    }
                }
            })
        })
        .collect()
}

fn land_after_review(harness: &Harness) -> Vec<LanderSettled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    lane::land_queue(
        &mut setup,
        reviews_then_lands,
        &lane::LanderOf::Branch,
        Mode::Once,
    )
    .unwrap()
}

#[test]
fn a_lander_review_that_passes_lands_the_candidate() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    let scoped = support::Scoped::default();
    harness.plan(SessionPlan {
        scoped: Some(Arc::clone(&scoped)),
        ..SessionPlan::says(lane::Submitted::Pass, "the greeting is right")
    });
    let settled = land_after_review(&harness);
    assert_eq!(settled[0].outcome_name(), "landed", "{settled:?}");
    assert_eq!(unit(&harness, id).state, State::Done);
    assert_eq!(
        scoped.lock().unwrap()[0].as_ref().unwrap().workspace,
        lane::landing_tree(&harness.state_dir, id, 1),
        "the reviewer's tools work in the tree it reads"
    );
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
    assert!(kinds(&harness).contains(&String::from("review")));
}

#[test]
fn a_lander_review_that_asks_for_fixes_sends_the_unit_back_with_its_findings() {
    let harness = Harness::new();
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    let before = remote_head(&harness);
    harness.plan(SessionPlan::says(lane::Submitted::Fix, REVIEW_FINDINGS));
    let settled = land_after_review(&harness);
    assert_eq!(settled[0].outcome_name(), "refused", "{settled:?}");
    let sent_back = unit(&harness, id);
    assert_eq!((sent_back.state, sent_back.refusals), (State::Queued, 1));
    let refusal: Refusal =
        serde_json::from_value(candidate(&harness, id).refusal.unwrap()).unwrap();
    let Refusal::Failed(findings) = refusal else {
        panic!("{refusal:?}");
    };
    assert_eq!(findings.why, REVIEW_FINDINGS);
    assert_eq!(remote_head(&harness), before);
}

#[test]
fn a_lander_review_of_a_second_attempt_reads_that_attempts_candidate_in_the_landing_tree() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::says(lane::Submitted::Fix, REVIEW_FINDINGS));
    assert_eq!(land_after_review(&harness)[0].outcome_name(), "refused");
    harness.plan(SessionPlan::writes("NOTES", "capital H asked for"));
    let settled = work(&harness, Mode::Once, lane_settings);
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    let second = candidate(&harness, id).commit;
    harness.plan(SessionPlan::says(
        lane::Submitted::Pass,
        "the greeting is right",
    ));
    let settled = land_after_review(&harness);
    assert_eq!(settled[0].outcome_name(), "landed", "{settled:?}");
    let landed = unit(&harness, id);
    assert_eq!((landed.state, landed.attempt), (State::Done, 2));
    assert_eq!(remote_file(&harness, "NOTES"), "capital H asked for");
    let reviewer = starts_of(&harness, "claude").pop().unwrap();
    assert!(support::prompt_of(&reviewer).contains(&second));
}

#[test]
fn a_recall_while_a_lander_review_runs_ends_its_tools_and_parks_the_unit() {
    let harness = Harness::new();
    let id = hand_off(&harness, SessionPlan::done("hello, world"));
    let scoped = support::Scoped::default();
    harness.plan(SessionPlan {
        recall_first: true,
        scoped: Some(Arc::clone(&scoped)),
        then: vec![exited(0)],
        ..SessionPlan::default()
    });
    let settled = land_after_review(&harness);
    assert_eq!(settled[0].outcome_name(), "stopped", "{settled:?}");
    assert_eq!(unit(&harness, id).state, State::Parked);
    assert_eq!(
        *scoped.lock().unwrap(),
        [Err(lane::Error::MovedOn.to_string())]
    );
}

#[test]
fn a_lander_waits_for_its_named_reviewer_without_suspending_the_landing() {
    let h = Harness::new();
    h.check_ends("suite", vec![exited(0)]);
    let id = hand_off(&h, SessionPlan::done("hello, world"));
    let mut store = h.store();
    let mut setup = h.setup(&mut store, &h.worker);
    setup.settings.holder = lane::LANDER_HOLDER.into();
    setup
        .named_workers
        .insert("reviewer".into(), Arc::new(lane::Codex::new("test")));
    setup.settings.tools_command = Some(vec!["wf".into(), "mcp".into()]);
    let path = h.dir.path().join("usage.json");
    setup.settings.usage_file = Some(path.clone());
    let now = h.clock.now();
    lane::take_limit_hit(&lane::Plan::Codex.file(&path), "quota", now, now).unwrap();
    h.plan(SessionPlan::says(lane::Submitted::Pass, "ok"));
    let settled = lane::land_queue(
        &mut setup,
        |desk, entries| review_with(desk, entries, Some(lane::WorkerChoice::named("reviewer"))),
        &lane::LanderOf::Branch,
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "landed");
    assert_eq!(unit(&h, id).state, State::Done);
    let starts = starts_of(&h, "codex");
    assert_eq!(starts.len(), 1);
    assert!(starts[0].launched_at >= now + lane::LIMIT_WAIT);
}
