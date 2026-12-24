#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::AtomicU32;

use lane::{Between, Mode, Stop};
use machines::unit::State;
use pull_requests::{
    EVERY, EXPECTS, LIST, Lane, PASSED_TEST, RESOLVED, add, effects, no_breaks_check,
    resolver_runs, unit, writes_the_list,
};
use support::crash_points::{
    Swept, at_no_point_and_then_every_point, at_no_point_and_then_every_point_in,
};
use support::fake_gh::FakeGh;
use support::{GREETING, Harness, PanicAt, SessionPlan, quiet_crashes, starts_of};

fn session_inputs(harness: &Harness) -> Vec<String> {
    harness
        .sql()
        .prepare("SELECT input FROM effect WHERE kind = 'session' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

const A_CONFLICT_SESSION: [&str; 3] = ["session 2", "check 2", "pull_request_push 1"];

#[test]
fn killed_after_a_conflict_session_began_a_base_that_moved_again_leaves_its_input_as_it_was() {
    quiet_crashes();
    let killed_after_it_began = at_no_point_and_then_every_point_in(&A_CONFLICT_SESSION, |at| {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        let id = add(&harness, "owner");
        harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::UntilEmpty);
        support::push_elsewhere(&harness.origin, GREETING, "hi");
        harness.plan(SessionPlan::done("hello, world"));
        harness.clock.advance(EVERY);
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            lane.work_with(Mode::UntilEmpty, &clock, &|_| Between::NothingDue)
        }))
        .is_err();
        let began = session_inputs(&harness);
        let killed_after_it_began = crashed && began.len() == 2;
        if killed_after_it_began {
            assert!(began[1].contains(&format!("elsewhere: {GREETING}")));
            support::push_elsewhere(&harness.origin, GREETING, "hi again");
            harness.plan(SessionPlan::done("hello, world"));
            for settled in lane.work(Mode::Once) {
                assert!(
                    matches!(settled.ended, Err(Stop::Suspended { .. })),
                    "killed at clock call {at:?}: {settled:?}"
                );
            }
            assert_eq!(
                session_inputs(&harness)[..2],
                began,
                "killed at clock call {at:?}"
            );
            assert_eq!(unit(&harness, id).attempt, 1, "killed at clock call {at:?}");
        }
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: killed_after_it_began,
        }
    });
    let at = killed_after_it_began.len();
    let killed_after_it_began = killed_after_it_began.iter().filter(|began| **began).count();
    assert!(killed_after_it_began > 3, "{killed_after_it_began} of {at}");
}

#[test]
fn killed_between_any_two_steps_the_lane_replays_to_one_pull_request_and_one_merge() {
    quiet_crashes();
    let killed = at_no_point_and_then_every_point(|at| {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        let id = add(&harness, "factory");
        harness.plan(SessionPlan::done("hello, world"));
        std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            lane.work_with(Mode::UntilEmpty, &clock, &|_| Between::NothingDue)
        }))
        .is_err();
        if crashed {
            lane.work(Mode::UntilEmpty);
        }
        let unit = unit(&harness, id);
        assert_eq!(
            (unit.state, unit.attempt),
            (State::Done, 1),
            "killed at clock call {at:?}"
        );
        assert_eq!(gh.pull_requests().len(), 1, "killed at clock call {at:?}");
        assert_eq!(
            support::git(&harness.origin, &["rev-list", "--count", "main"]),
            "2",
            "killed at clock call {at:?}: {:?}",
            gh.calls()
        );
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: (),
        }
    });
    assert!(killed.len() > 10, "{}", killed.len());
}

const A_SETTLED_CONFLICT: [&str; 5] = [
    "pull_request_sync 1",
    "pull_request_resolve 1",
    "pull_request_push 1",
    "pull_request_merged_already 2",
    "check 2",
];

#[test]
fn killed_between_any_two_steps_a_settled_conflict_is_resolved_merged_and_pushed_once() {
    quiet_crashes();
    let killed = at_no_point_and_then_every_point_in(&A_SETTLED_CONFLICT, |at| {
        RESOLVED.take();
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        no_breaks_check(&harness, &gh);
        let id = add(&harness, "factory-resolves");
        harness.plan(writes_the_list());
        lane.work(Mode::Once);
        let opened = gh.head_of(1);
        support::push_elsewhere(&harness.origin, LIST, "theirs");
        std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
        harness.clock.advance(EVERY);
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            lane.work_with(Mode::UntilEmpty, &clock, &|_| Between::NothingDue)
        }))
        .is_err();
        if crashed {
            lane.work(Mode::UntilEmpty);
        }
        let unit = unit(&harness, id);
        assert_eq!(
            (unit.state, unit.attempt),
            (State::Done, 1),
            "killed at clock call {at:?}"
        );
        assert_eq!(resolver_runs().len(), 1, "killed at clock call {at:?}");
        for step in [lane::RESOLVE_STEP, "pull_request_push"] {
            assert_eq!(
                effects(&harness, step),
                1,
                "{step} killed at clock call {at:?}"
            );
        }
        let head = gh.head_of(1);
        assert_eq!(
            support::git(
                &harness.origin,
                &["rev-list", "--merges", &format!("{opened}..{head}")],
            ),
            head,
            "killed at clock call {at:?}"
        );
        assert_eq!(starts_of(&harness, "claude").len(), 1);
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: (),
        }
    });
    assert!(killed.len() > 10, "{}", killed.len());
}

const A_RECHECK: [&str; 7] = [
    "pull_request_base_sync 1",
    "pull_request_push 1",
    "pull_request_merged_already 2",
    "check 3",
    "check 4",
    "pull_request_merged_already 3",
    "pull_request_base_sync 2",
];

#[test]
fn killed_between_any_two_steps_a_recheck_of_a_moved_base_pushes_and_merges_once() {
    quiet_crashes();
    let killed = at_no_point_and_then_every_point_in(&A_RECHECK, |at| {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        let origin = harness.origin.clone();
        let moved = std::sync::Mutex::new(false);
        harness.check_does(EXPECTS, move |spec| {
            let mut moved = moved.lock().unwrap();
            if !*moved {
                support::push_elsewhere(&origin, "other.txt", "from main");
                *moved = true;
            }
            std::fs::write(&spec.output, "ok\n").unwrap();
            vec![support::exited(0)]
        });
        let id = add(&harness, "factory-rechecks");
        harness.plan(SessionPlan::done("hello, world"));
        std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            lane.work_with(Mode::UntilEmpty, &clock, &|_| Between::NothingDue)
        }))
        .is_err();
        if crashed {
            lane.work(Mode::UntilEmpty);
        }
        let unit = unit(&harness, id);
        assert_eq!(
            (unit.state, unit.attempt),
            (State::Done, 1),
            "killed at clock call {at:?}"
        );
        assert_eq!(gh.pull_requests().len(), 1, "killed at clock call {at:?}");
        assert_eq!(
            effects(&harness, "pull_request_push"),
            1,
            "killed at clock call {at:?}"
        );
        assert_eq!(
            effects(&harness, lane::BASE_SYNC_STEP),
            2,
            "killed at clock call {at:?}"
        );
        assert_eq!(
            support::git(&harness.origin, &["rev-list", "--count", "main"]),
            "3",
            "killed at clock call {at:?}: {:?}",
            gh.calls()
        );
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: (),
        }
    });
    assert!(killed.len() > 10, "{}", killed.len());
}
