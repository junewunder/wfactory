#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use lane::{Clock, LanderSettled, Mode, Programs, Refusal, Settings};
use machines::unit::State;
use support::crash_points::{at_every_chosen_point, every_one_resumed, interrupted, resumed};
use support::{
    Harness, SessionPlan, captured, exited, fix_and_hand_off, fixes_and_writes, push_elsewhere,
    remote_head, remote_holds, starts_of,
};
use tracker::{Tracker, UnitId};

fn hands_off(plans: Vec<SessionPlan>) -> Harness {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    for (at, plan) in plans.into_iter().enumerate() {
        Tracker::new(&mut harness.store())
            .add(
                &format!("change {at}"),
                "Make the greeting say hello, world.",
                "unit",
                harness.clock.now(),
            )
            .unwrap();
        harness.plan(plan);
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let programs = Programs::new().with("unit", fix_and_hand_off);
        let settled = lane::work(&mut setup, &programs, Mode::Once).unwrap();
        assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    }
    harness
}

fn four_files() -> Harness {
    hands_off(
        ["a.txt", "b.txt", "c.txt", "d.txt"]
            .map(fixes_and_writes)
            .into(),
    )
}

fn land_on(harness: &Harness, clock: &dyn Clock, mode: Mode, most: u32) -> Vec<LanderSettled> {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings = Settings {
        holder: String::from(lane::LANDER_HOLDER),
        lands_in_stacks_of: most,
        ..setup.settings
    };
    lane::land_queue(&mut setup, lane::serial, &lane::LanderOf::Branch, mode).unwrap()
}

fn land(harness: &Harness) -> Vec<LanderSettled> {
    land_on(harness, &*harness.clock, Mode::UntilEmpty, 8)
}

fn land_rounds(harness: &Harness, rounds: usize) -> Vec<Vec<LanderSettled>> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    setup.settings.lands_in_stacks_of = 8;
    let mut round = || {
        lane::land_queue(
            &mut setup,
            lane::serial,
            &lane::LanderOf::Branch,
            Mode::Once,
        )
        .unwrap()
    };
    (0..rounds).map(|_| round()).collect()
}

fn state(harness: &Harness, unit: i64) -> State {
    Tracker::new(&mut harness.store())
        .show(UnitId(unit))
        .unwrap()
        .0
        .state
}

fn outcomes(settled: &[LanderSettled]) -> Vec<(i64, &'static str)> {
    settled
        .iter()
        .map(|one| (one.unit.0, one.outcome_name()))
        .collect()
}

fn suite_fails_beside(harness: &Harness, file: &'static str) {
    harness.check_does("suite", move |spec| {
        vec![exited(i32::from(spec.dir.join(file).exists()))]
    });
}

#[test]
fn changes_that_pass_together_land_after_one_run_of_a_check_they_share() {
    let harness = four_files();
    let (settled, capture) = captured(|| land(&harness));
    assert_eq!(
        outcomes(&settled),
        [(2, "landed"), (3, "landed"), (4, "landed"), (1, "landed")]
    );
    assert_eq!(starts_of(&harness, "suite").len(), 1);
    let mut commits = Vec::new();
    for unit in 1..=4 {
        assert_eq!(state(&harness, unit), State::Done);
        let candidate = Tracker::new(&mut harness.store())
            .candidates(UnitId(unit))
            .unwrap()
            .pop()
            .unwrap();
        commits.push(candidate.landed.unwrap());
        assert!(!lane::landing_tree(&harness.state_dir, UnitId(unit), 1).exists());
    }
    assert_eq!(commits[3], remote_head(&harness));
    commits.dedup();
    assert_eq!(commits.len(), 4, "each change lands as its own commit");
    for file in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        assert!(remote_holds(&harness, file), "{file}");
    }
    let ended = capture.named("stack.ended");
    assert_eq!(
        (ended[0]["members"].as_str(), ended[0]["outcome"].as_str()),
        ("4", "landed")
    );
}

#[test]
fn a_stack_that_fails_is_halved_until_only_the_change_at_fault_is_refused() {
    let harness = four_files();
    suite_fails_beside(&harness, "c.txt");
    let settled: Vec<_> = land_rounds(&harness, 5)
        .iter()
        .map(|round| outcomes(round))
        .collect();
    assert_eq!(
        settled,
        [
            vec![
                (2, "put_back"),
                (3, "put_back"),
                (4, "put_back"),
                (1, "put_back")
            ],
            vec![(2, "landed"), (1, "landed")],
            vec![(4, "put_back"), (3, "put_back")],
            vec![(3, "refused")],
            vec![(4, "landed")],
        ]
    );
    assert!(!remote_holds(&harness, "c.txt"));
    for unit in [1, 2, 4] {
        assert_eq!(state(&harness, unit), State::Done, "unit {unit}");
        let candidates = Tracker::new(&mut harness.store())
            .candidates(UnitId(unit))
            .unwrap();
        assert_eq!(candidates[0].put_backs, 0, "a split counts against nobody");
    }
}

#[test]
fn a_change_that_conflicts_with_the_stack_beneath_it_is_judged_alone_after_the_rest_landed() {
    let writes = |content: &str| SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes("same.txt", content)
    };
    let harness = hands_off(vec![
        writes("one"),
        writes("two"),
        fixes_and_writes("other.txt"),
    ]);
    let rounds = land_rounds(&harness, 2);
    assert_eq!(
        outcomes(&rounds[0]),
        [(2, "put_back"), (3, "landed"), (1, "landed")]
    );
    let alone = &rounds[1][0];
    assert_eq!(alone.unit, UnitId(2));
    assert!(
        matches!(alone.ended, Ok(Err(Refusal::Conflict { .. }))),
        "{alone:?}"
    );
}

#[test]
fn a_change_recalled_while_its_stack_is_checked_does_not_land_and_the_rest_do() {
    let harness = four_files();
    let (db, now) = (harness.db.clone(), harness.clock.now());
    let runs = Arc::new(AtomicU32::new(0));
    harness.check_does("suite", move |_| {
        if runs.fetch_add(1, Ordering::SeqCst) == 0 {
            let mut store =
                store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
            Tracker::new(&mut store).recall(UnitId(3), "", now).unwrap();
        }
        vec![exited(0)]
    });
    land(&harness);
    assert_eq!(state(&harness, 3), State::Parked);
    assert!(!remote_holds(&harness, "c.txt"));
    for unit in [1, 2, 4] {
        assert_eq!(state(&harness, unit), State::Done, "unit {unit}");
    }
}

#[test]
fn a_branch_that_moves_while_a_stack_is_checked_has_the_stack_checked_again_on_it() {
    let harness = four_files();
    let origin = harness.origin.clone();
    let runs = Arc::new(AtomicU32::new(0));
    let seen = runs.clone();
    harness.check_does("suite", move |_| {
        if runs.fetch_add(1, Ordering::SeqCst) == 0 {
            push_elsewhere(&origin, "elsewhere.txt", "moved");
        }
        vec![exited(0)]
    });
    land(&harness);
    assert_eq!(seen.load(Ordering::SeqCst), 2);
    for unit in 1..=4 {
        assert_eq!(state(&harness, unit), State::Done, "unit {unit}");
    }
    assert!(remote_holds(&harness, "elsewhere.txt"));
}

#[test]
fn a_lander_told_to_check_one_at_a_time_makes_no_stack() {
    let harness = four_files();
    land_on(&harness, &*harness.clock, Mode::UntilEmpty, 1);
    assert_eq!(starts_of(&harness, "suite").len(), 4);
}

#[test]
fn a_crash_at_every_clock_read_of_a_stack_resumes_to_the_same_landing_and_one_check() {
    let points = at_every_chosen_point(
        |points| points,
        || {
            let harness = hands_off(["a.txt", "b.txt", "c.txt"].map(fixes_and_writes).into());
            support::crash_points::watch(&harness);
            harness
        },
        |harness, clock| {
            land_on(harness, clock, Mode::Once, 8);
        },
        |harness, at| {
            let step = interrupted(harness);
            let checked = resumed(
                at,
                || {
                    land_on(harness, &*harness.clock, Mode::UntilEmpty, 8);
                    Ok::<_, lane::Error>(3)
                },
                || {
                    for unit in 1..=3 {
                        if state(harness, unit) != State::Done {
                            return Err(format!("unit {unit} is {}", state(harness, unit)));
                        }
                    }
                    let suites = starts_of(harness, "suite").len();
                    if suites != 1 {
                        return Err(format!("the suite ran {suites} times"));
                    }
                    Ok(())
                },
            );
            (step, checked)
        },
    );
    every_one_resumed(
        "stack crash sweep",
        &points,
        &["stack", "stack_rebase", "check", "stack_push", "push"],
    );
}

#[test]
fn a_change_git_cannot_place_counts_against_no_other_change_of_its_stack() {
    let harness = four_files();
    let missing = "0123456789012345678901234567890123456789";
    let conn = rusqlite::Connection::open(&harness.db).unwrap();
    let changed = conn
        .execute(
            "UPDATE candidate SET checked = replace(checked, commit_sha, ?1), commit_sha = ?1 WHERE unit = 2",
            [missing],
        )
        .unwrap();
    assert_eq!(changed, 1);
    drop(conn);
    land(&harness);
    for unit in [1, 3, 4] {
        assert_eq!(state(&harness, unit), State::Done, "unit {unit}");
        let candidates = Tracker::new(&mut harness.store())
            .candidates(UnitId(unit))
            .unwrap();
        assert_eq!(candidates[0].put_backs, 0, "unit {unit}");
    }
    assert_eq!(state(&harness, 2), State::Stuck);
}

#[test]
fn a_stack_whose_branch_moves_during_every_check_is_not_checked_without_end() {
    let harness = four_files();
    let origin = harness.origin.clone();
    let runs = Arc::new(AtomicU32::new(0));
    let seen = runs.clone();
    harness.check_does("suite", move |_| {
        let run = runs.fetch_add(1, Ordering::SeqCst);
        assert!(run < 100, "the stack is checked without end");
        push_elsewhere(&origin, &format!("elsewhere-{run}.txt"), "moved");
        vec![exited(0)]
    });
    land(&harness);
    assert!(seen.load(Ordering::SeqCst) < 100);
    assert_ne!(state(&harness, 1), State::Landing);
}
