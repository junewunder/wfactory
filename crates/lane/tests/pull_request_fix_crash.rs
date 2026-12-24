#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::AtomicU32;

use lane::{Between, Mode, Submitted};
use machines::unit::State;
use pull_requests::{
    Lane, POSTS_STATUS, REFUSAL, add, effects, gated, heads_in, opened_with_failing_checks,
    posts_after_the_review, posts_in_its_gate_and_reviews_no_fix, records_pushed_heads,
    reviewed_commits, unit,
};
use support::crash_points::{
    Swept, at_no_point_and_then_every_point_in, at_no_point_and_then_once_in_each,
};
use support::fake_gh::FakeGh;
use support::{Harness, PanicAt, SessionPlan, quiet_crashes, starts_of};

const A_REFUSED_FIX: [&str; 8] = [
    "pull_request_sync 1",
    "pull_request_findings 1",
    "review 1",
    "pull_request_merged_already 2",
    "session 3",
    "check 3",
    "review 2",
    "pull_request_push 1",
];

#[test]
fn killed_between_any_two_steps_a_refused_fix_is_corrected_reviewed_and_pushed_once() {
    quiet_crashes();
    let killed = at_no_point_and_then_every_point_in(&A_REFUSED_FIX, |at| {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        let pushed = records_pushed_heads(&harness, &gh);
        let id = add(&harness, "factory-reviews");
        let opened = opened_with_failing_checks(&harness, &gh, &lane);
        harness.plan(SessionPlan::writes("notes.txt", "refused"));
        harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
        harness.plan(SessionPlan::writes("notes.txt", "corrected"));
        harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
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
        let reviewed = reviewed_commits(&harness);
        assert_eq!(reviewed.len(), 2, "killed at clock call {at:?}");
        assert_eq!(
            heads_in(&pushed),
            [opened, reviewed[1].clone()],
            "killed at clock call {at:?}"
        );
        assert_eq!(
            starts_of(&harness, "claude").len(),
            5,
            "killed at clock call {at:?}"
        );
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: (),
        }
    });
    assert!(killed.len() > 10, "{}", killed.len());
}

const WHERE_AN_OLDER_BUILD_STOPS: [&str; 9] = [
    "pull_request_sync 1",
    "pull_request_findings 1",
    "session 2",
    "check 2",
    "check 3",
    "pull_request_push 1",
    "pull_request_base_sync 1",
    "pull_request_merge 1",
    "pull_request_landed 1",
];

#[test]
fn a_fix_an_older_build_was_killed_in_lands_in_the_same_attempt_reviewed_unless_its_status_was_posted()
 {
    quiet_crashes();
    let reviewed = at_no_point_and_then_once_in_each(&WHERE_AN_OLDER_BUILD_STOPS, |at| {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        harness.check_ends(POSTS_STATUS, vec![support::exited(0)]);
        let before = Lane {
            owner_program: posts_in_its_gate_and_reviews_no_fix,
            ..Lane::new(&harness, &gh)
        };
        let id = add(&harness, "owner");
        opened_with_failing_checks(&harness, &gh, &before);
        harness.plan(SessionPlan::writes("notes.txt", "fixed"));
        harness.plan_review(SessionPlan::says(Submitted::Pass, "read it all"));
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            before.work_with(Mode::UntilEmpty, &clock, &|_| Between::NothingDue)
        }))
        .is_err();
        let posting = !gated(&harness, POSTS_STATUS).is_empty();
        if crashed {
            Lane {
                build: support::next_build(),
                owner_program: posts_after_the_review,
                ..Lane::new(&harness, &gh)
            }
            .work(Mode::UntilEmpty);
        }
        let unit = unit(&harness, id);
        assert_eq!(
            (unit.state, unit.attempt),
            (State::Done, 1),
            "killed at clock call {at:?}"
        );
        assert_eq!(
            effects(&harness, "review"),
            i64::from(crashed && !posting),
            "killed at clock call {at:?}"
        );
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: !posting,
        }
    });
    assert!(
        reviewed.contains(&true) && reviewed.contains(&false),
        "{reviewed:?}"
    );
}
