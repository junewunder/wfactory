#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/stacking.rs"]
mod stacking;
mod support;

use lane::{Clock, Mode};
use machines::unit::State;
use stacking::{hands_off, state, suite_fails_beside};
use support::crash_points::{
    Points, at_every_chosen_point, every_one_resumed, interrupted, resumed,
};
use support::{Harness, exited, fixes_and_writes, push_elsewhere, remote_holds, starts_of};
use tracker::{Tracker, UnitId};

fn land_all_that_wait(harness: &Harness, clock: &dyn Clock) {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    setup.settings.lands_in_stacks_of = 8;
    while !lane::nothing_to_land(setup.store).unwrap() {
        lane::land_queue(
            &mut setup,
            lane::serial,
            &lane::LanderOf::Branch,
            Mode::Once,
        )
        .unwrap();
    }
}

fn crashes_everywhere_and_resumes(
    label: &str,
    chosen: impl FnOnce(Points) -> Points,
    prepare: impl Fn(&Harness) + Sync,
    settled: impl Fn(&Harness) -> Result<(), String> + Sync,
    steps: &[&str],
) {
    let points = at_every_chosen_point(
        chosen,
        || {
            let harness = hands_off(["a.txt", "b.txt", "c.txt"].map(fixes_and_writes).into());
            prepare(&harness);
            support::crash_points::watch(&harness);
            harness
        },
        |harness, clock| {
            land_all_that_wait(harness, clock);
        },
        |harness, at| {
            let step = interrupted(harness);
            let checked = resumed(
                at,
                || {
                    land_all_that_wait(harness, &*harness.clock);
                    Ok::<_, lane::Error>(3)
                },
                || settled(harness),
            );
            (step, checked)
        },
    );
    every_one_resumed(label, &points, steps);
}

fn are(harness: &Harness, expected: [State; 3]) -> Result<(), String> {
    let states = [1, 2, 3].map(|unit| state(harness, unit));
    if states == expected {
        Ok(())
    } else {
        Err(format!("the units are {states:?}"))
    }
}

#[test]
fn a_crash_at_every_clock_read_of_a_stack_resumes_to_the_same_landing_and_one_check() {
    crashes_everywhere_and_resumes(
        "stack crash sweep",
        |points| points,
        |_| {},
        |harness| {
            are(harness, [State::Done; 3])?;
            match starts_of(harness, "suite").len() {
                1 => Ok(()),
                suites => Err(format!("the suite ran {suites} times")),
            }
        },
        &["stack", "stack_rebase", "check", "stack_push", "push"],
    );
}

#[test]
fn a_crash_at_every_clock_read_of_a_stack_that_fails_still_refuses_only_the_change_at_fault() {
    crashes_everywhere_and_resumes(
        "failing stack crash sweep",
        Points::only_the_first_in_every_step,
        |harness| suite_fails_beside(harness, "c.txt"),
        |harness| {
            for (file, lands) in [("a.txt", true), ("b.txt", true), ("c.txt", false)] {
                if remote_holds(harness, file) != lands {
                    return Err(format!("{file} should land: {lands}"));
                }
            }
            are(harness, [State::Done, State::Done, State::Queued])
        },
        &["stack", "stack_rebase", "check"],
    );
}

#[test]
fn a_crash_at_every_clock_read_of_a_stack_whose_branch_moves_lands_it_on_the_moved_branch() {
    crashes_everywhere_and_resumes(
        "moved stack crash sweep",
        Points::only_the_first_in_every_step,
        |harness| {
            let origin = harness.origin.clone();
            harness.check_does("suite", move |_| {
                let files = support::git(&origin, &["ls-tree", "--name-only", "main"]);
                if !files.contains("elsewhere.txt") {
                    push_elsewhere(&origin, "elsewhere.txt", "moved");
                }
                vec![exited(0)]
            });
        },
        |harness| are(harness, [State::Done; 3]),
        &["stack", "stack_rebase", "check"],
    );
}

#[test]
fn a_crash_at_every_clock_read_of_a_stack_with_a_recalled_change_never_lands_that_one() {
    crashes_everywhere_and_resumes(
        "recalled stack crash sweep",
        Points::only_the_first_in_every_step,
        |harness| {
            let (db, now) = (harness.db.clone(), harness.clock.now());
            harness.check_does("suite", move |_| {
                let mut store =
                    store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
                let mut tracker = Tracker::new(&mut store);
                if tracker.show(UnitId(3)).unwrap().0.state == State::Landing {
                    tracker.recall(UnitId(3), "", now).unwrap();
                }
                vec![exited(0)]
            });
        },
        |harness| {
            if remote_holds(harness, "c.txt") {
                return Err(String::from("the recalled change landed"));
            }
            are(harness, [State::Done, State::Done, State::Parked])
        },
        &["stack", "stack_rebase", "check"],
    );
}
