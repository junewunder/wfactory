#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use lane::{Between, Clock, Mode, Stop};
use machines::unit::State;
use pull_requests::{
    EVERY, EXPECTS, LIST, Lane, PASSED_TEST, RESOLVED, add, effects, no_breaks_check,
    resolver_runs, unit, writes_the_list,
};
use support::crash_points::{
    at_no_point_and_then_every_point, at_no_point_and_then_every_point_in, remember,
    remember_what_is_in,
};
use support::fake_gh::FakeGh;
use support::{GREETING, Harness, SessionPlan, starts_of};
use tracker::UnitId;

struct World {
    harness: Harness,
    gh: FakeGh,
    id: UnitId,
}

impl World {
    fn with_a(kind: &str) -> World {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let id = add(&harness, kind);
        World { harness, gh, id }
    }

    fn lane(&self) -> Lane<'_> {
        Lane::new(&self.harness, &self.gh)
    }

    fn work(&self, clock: &dyn Clock) {
        self.lane()
            .work_with(Mode::UntilEmpty, clock, &|_| Between::NothingDue)
            .unwrap();
    }

    fn resume(&self, at: Option<u32>) {
        if at.is_some() {
            self.work(&*self.harness.clock);
        }
    }

    fn finished_in_one_attempt(&self, at: Option<u32>) {
        let unit = unit(&self.harness, self.id);
        assert_eq!(
            (unit.state, unit.attempt),
            (State::Done, 1),
            "killed at clock call {at:?}"
        );
    }
}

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
    let opened_before_the_base_moved = || {
        let world = World::with_a("owner");
        world.harness.plan(SessionPlan::done("hello, world"));
        world.lane().work(Mode::UntilEmpty);
        support::push_elsewhere(&world.harness.origin, GREETING, "hi");
        world.harness.plan(SessionPlan::done("hello, world"));
        world.harness.clock.advance(EVERY);
        world
    };
    let killed_after_it_began = at_no_point_and_then_every_point_in(
        &A_CONFLICT_SESSION,
        opened_before_the_base_moved,
        World::work,
        |world, at| {
            let harness = &world.harness;
            let began = session_inputs(harness);
            let killed_after_it_began = at.is_some() && began.len() == 2;
            if killed_after_it_began {
                assert!(began[1].contains(&format!("elsewhere: {GREETING}")));
                support::push_elsewhere(&harness.origin, GREETING, "hi again");
                harness.plan(SessionPlan::done("hello, world"));
                for settled in world.lane().work(Mode::Once) {
                    assert!(
                        matches!(settled.ended, Err(Stop::Suspended { .. })),
                        "killed at clock call {at:?}: {settled:?}"
                    );
                }
                assert_eq!(
                    session_inputs(harness)[..2],
                    began,
                    "killed at clock call {at:?}"
                );
                assert_eq!(
                    unit(harness, world.id).attempt,
                    1,
                    "killed at clock call {at:?}"
                );
            }
            killed_after_it_began
        },
    );
    let at = killed_after_it_began.len();
    let killed_after_it_began = killed_after_it_began.iter().filter(|began| **began).count();
    assert!(killed_after_it_began > 3, "{killed_after_it_began} of {at}");
}

#[test]
fn killed_between_any_two_steps_the_lane_replays_to_one_pull_request_and_one_merge() {
    let passes_on_github = || {
        let world = World::with_a("factory");
        world.harness.plan(SessionPlan::done("hello, world"));
        std::fs::write(world.gh.state.join("checks"), PASSED_TEST).unwrap();
        world
    };
    let killed = at_no_point_and_then_every_point(passes_on_github, World::work, |world, at| {
        world.resume(at);
        world.finished_in_one_attempt(at);
        let gh = &world.gh;
        assert_eq!(gh.pull_requests().len(), 1, "killed at clock call {at:?}");
        assert_eq!(
            support::git(&world.harness.origin, &["rev-list", "--count", "main"]),
            "2",
            "killed at clock call {at:?}: {:?}",
            gh.calls()
        );
    });
    assert!(killed.len() > 10, "{}", killed.len());
}

#[test]
fn a_unit_called_off_between_any_two_steps_is_done_exactly_when_its_pull_request_was_merged() {
    let passes_on_github = || {
        let world = World::with_a("factory");
        world.harness.plan(SessionPlan::done("hello, world"));
        std::fs::write(world.gh.state.join("checks"), PASSED_TEST).unwrap();
        world
    };
    let ends = at_no_point_and_then_every_point(passes_on_github, World::work, |world, at| {
        let harness = &world.harness;
        if unit(harness, world.id).state != State::Claimed {
            return None;
        }
        let commits = || support::git(&harness.origin, &["rev-list", "--count", "main"]);
        let before = commits();
        tracker::Tracker::new(&mut harness.store())
            .park(world.id, "not this way", harness.clock.now())
            .unwrap();
        world.work(&*harness.clock);
        assert_eq!(commits(), before, "merged after it was called off, {at:?}");
        let end = if before == "2" {
            State::Done
        } else {
            State::Parked
        };
        assert_eq!(
            unit(harness, world.id).state,
            end,
            "killed at clock call {at:?}, {}",
            support::crash_points::interrupted(harness)
        );
        Some(end)
    });
    for end in [State::Parked, State::Done] {
        assert!(ends.contains(&Some(end)), "no crash ended {end}: {ends:?}");
    }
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
    let opened_before_a_conflict = || {
        RESOLVED.take();
        let world = World::with_a("factory-resolves");
        remember(resolver_runs, |runs| RESOLVED.set(runs.clone()));
        no_breaks_check(&world.harness, &world.gh);
        world.harness.plan(writes_the_list());
        world.lane().work(Mode::Once);
        let opened = world.gh.head_of(1);
        support::push_elsewhere(&world.harness.origin, LIST, "theirs");
        std::fs::write(world.gh.state.join("checks"), PASSED_TEST).unwrap();
        world.harness.clock.advance(EVERY);
        (world, opened)
    };
    let killed = at_no_point_and_then_every_point_in(
        &A_SETTLED_CONFLICT,
        opened_before_a_conflict,
        |(world, _), clock| world.work(clock),
        |(world, opened), at| {
            world.resume(at);
            world.finished_in_one_attempt(at);
            assert_eq!(resolver_runs().len(), 1, "killed at clock call {at:?}");
            for step in [lane::RESOLVE_STEP, "pull_request_push"] {
                assert_eq!(
                    effects(&world.harness, step),
                    1,
                    "{step} killed at clock call {at:?}"
                );
            }
            let head = world.gh.head_of(1);
            assert_eq!(
                support::git(
                    &world.harness.origin,
                    &["rev-list", "--merges", &format!("{opened}..{head}")],
                ),
                head,
                "killed at clock call {at:?}"
            );
            assert_eq!(starts_of(&world.harness, "claude").len(), 1);
        },
    );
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
    let whose_base_moves_in_its_check = || {
        let world = World::with_a("factory-rechecks");
        let origin = world.harness.origin.clone();
        let moved = std::sync::Arc::new(std::sync::Mutex::new(false));
        remember_what_is_in(&moved);
        world.harness.check_does(EXPECTS, move |spec| {
            let mut moved = moved.lock().unwrap();
            if !*moved {
                support::push_elsewhere(&origin, "other.txt", "from main");
                *moved = true;
            }
            std::fs::write(&spec.output, "ok\n").unwrap();
            vec![support::exited(0)]
        });
        world.harness.plan(SessionPlan::done("hello, world"));
        std::fs::write(world.gh.state.join("checks"), PASSED_TEST).unwrap();
        world
    };
    let killed = at_no_point_and_then_every_point_in(
        &A_RECHECK,
        whose_base_moves_in_its_check,
        World::work,
        |world, at| {
            world.resume(at);
            world.finished_in_one_attempt(at);
            let (harness, gh) = (&world.harness, &world.gh);
            assert_eq!(gh.pull_requests().len(), 1, "killed at clock call {at:?}");
            assert_eq!(
                effects(harness, "pull_request_push"),
                1,
                "killed at clock call {at:?}"
            );
            assert_eq!(
                effects(harness, lane::BASE_SYNC_STEP),
                2,
                "killed at clock call {at:?}"
            );
            assert_eq!(
                support::git(&harness.origin, &["rev-list", "--count", "main"]),
                "3",
                "killed at clock call {at:?}: {:?}",
                gh.calls()
            );
        },
    );
    assert!(killed.len() > 10, "{}", killed.len());
}
