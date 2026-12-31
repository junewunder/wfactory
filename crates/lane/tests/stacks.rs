#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/stacking.rs"]
mod stacking;
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use lane::{Clock, LanderSettled, Mode, Refusal};
use machines::unit::State;
use stacking::{hands_off, hands_off_in, hands_off_more, land_on, state, suite_fails_beside};
use support::{
    Harness, SessionPlan, captured, exited, fixes_and_writes, push_elsewhere, remote_head,
    remote_holds, starts_of, takes_the_next_push_and_goes_away,
    takes_the_next_push_and_never_answers,
};
use tracker::{Tracker, UnitId};

fn four_files() -> Harness {
    hands_off(
        ["a.txt", "b.txt", "c.txt", "d.txt"]
            .map(fixes_and_writes)
            .into(),
    )
}

fn four_files_and_nothing_shared() -> Harness {
    let harness = Harness::new();
    push_elsewhere(&harness.origin, support::GREETING, "hello, world");
    let plans = ["a.txt", "b.txt", "c.txt", "d.txt"].map(|file| SessionPlan::writes(file, file));
    hands_off_in(harness, plans.into())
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

fn outcomes(settled: &[LanderSettled]) -> Vec<(i64, &'static str)> {
    settled
        .iter()
        .map(|one| (one.unit.0, one.outcome_name()))
        .collect()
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
    assert_eq!(capture.named("land.ended").len(), 4);
    let mut landed: Vec<_> = capture
        .named("landing.moved")
        .iter()
        .filter(|moved| moved["to"] == "landed")
        .map(|moved| moved["unit"].to_string())
        .collect();
    landed.sort();
    landed.dedup();
    assert_eq!(landed.len(), 4, "each change logs its own way to landed");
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

fn each_is_undone_by_what_it_landed(harness: &Harness) {
    let asked = lane::Undoing {
        commits: &lane::Commits::Wf,
        root: &harness.root,
        remote: Some("origin"),
        branch: "origin/main",
        git_limit: lane::DEFAULT_GIT_LIMIT,
    };
    for (unit, file) in (1..).zip(["a.txt", "b.txt", "c.txt", "d.txt"]) {
        let (unit, _) = Tracker::new(&mut harness.store())
            .show(UnitId(unit))
            .unwrap();
        let undone = lane::undo(&harness.store(), &asked, &unit, "it broke").unwrap();
        let lane::Revert::Made { commit, .. } = &undone.revert else {
            panic!("{undone:?}");
        };
        let changed = support::git(
            &harness.root,
            &["diff", "--name-status", "origin/main", commit],
        );
        assert!(changed.contains(&format!("D\t{file}")), "{changed}");
        assert_eq!(changed.matches("D\t").count(), 1, "{changed}");
    }
}

#[test]
fn a_stack_whose_push_landed_unanswered_is_found_on_the_branch_and_lands_once() {
    let harness = four_files_and_nothing_shared();
    takes_the_next_push_and_never_answers(&harness.origin);
    let settled = land(&harness);
    assert_eq!(
        outcomes(&settled),
        [(2, "landed"), (3, "landed"), (4, "landed"), (1, "landed")]
    );
    each_is_undone_by_what_it_landed(&harness);
}

#[test]
fn a_stack_that_landed_as_its_remote_went_away_lands_again_and_each_change_can_be_undone() {
    let harness = four_files_and_nothing_shared();
    let away = harness.origin.with_extension("away");
    takes_the_next_push_and_goes_away(&harness.origin, &away);
    let first = land_rounds(&harness, 1).remove(0);
    assert!(
        first.iter().all(|one| one.outcome_name() == "put_back"),
        "{first:?}"
    );
    std::fs::rename(&away, &harness.origin).unwrap();
    land(&harness);
    for unit in 1..=4 {
        assert_eq!(state(&harness, unit), State::Done, "unit {unit}");
    }
    each_is_undone_by_what_it_landed(&harness);
}

#[test]
fn a_stack_that_landed_and_could_not_be_recorded_lands_again_and_each_change_can_be_undone() {
    let harness = four_files_and_nothing_shared();
    let sql = harness.sql();
    sql.execute_batch(
        "CREATE TRIGGER disk_full BEFORE UPDATE OF result ON effect WHEN NEW.kind = 'push'
         BEGIN SELECT RAISE(ABORT, 'disk full'); END",
    )
    .unwrap();
    land_rounds(&harness, 1);
    for file in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        assert!(remote_holds(&harness, file), "{file}");
    }
    sql.execute_batch("DROP TRIGGER disk_full").unwrap();
    land(&harness);
    for unit in 1..=4 {
        assert_eq!(state(&harness, unit), State::Done, "unit {unit}");
    }
    each_is_undone_by_what_it_landed(&harness);
}

#[test]
fn a_change_that_landed_in_a_stack_is_undone_without_the_changes_that_landed_with_it() {
    let harness = four_files_and_nothing_shared();
    land(&harness);
    each_is_undone_by_what_it_landed(&harness);
}

#[test]
fn a_change_built_on_a_commit_the_branch_dropped_stays_out_of_a_stack_led_by_another() {
    let harness = hands_off(vec![fixes_and_writes("a.txt")]);
    let dropped = support::lands_what_will_be_dropped(&harness);
    hands_off_more(&harness, vec![fixes_and_writes("b.txt")]);
    support::moves_the_branch_back(&harness.origin);
    hands_off_more(&harness, vec![fixes_and_writes("c.txt")]);
    support::git(
        &harness.root,
        &["reflog", "expire", "--expire=now", "--all"],
    );
    land(&harness);
    for unit in [1, 3] {
        assert_eq!(state(&harness, unit), State::Done, "unit {unit}");
    }
    support::stuck_for(&harness, UnitId(2), &dropped);
    assert!(!remote_holds(&harness, support::DROPPED));
}

#[test]
fn a_change_that_cannot_be_stacked_waits_in_the_queue_while_the_stack_before_it_is_checked() {
    let harness = four_files();
    let sql = harness.sql();
    sql.execute("UPDATE candidate SET checks = '[]' WHERE unit = 3", [])
        .unwrap();
    let db = harness.db.clone();
    harness.check_does("suite", move |_| {
        let mut store = store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        let (third, _) = Tracker::new(&mut store).show(UnitId(3)).unwrap();
        assert_ne!(third.state, State::Landing);
        vec![exited(0)]
    });
    let rounds: Vec<_> = land_rounds(&harness, 1)
        .iter()
        .map(|round| outcomes(round))
        .collect();
    assert_eq!(rounds, [[(2, "landed"), (1, "landed")]]);
    assert_eq!(state(&harness, 3), State::ReadyToLand);
    assert_eq!(state(&harness, 4), State::ReadyToLand);
}

#[test]
fn until_the_factory_asks_for_more_only_changes_with_keyed_checks_are_stacked() {
    let harness = four_files();
    let keyed = harness
        .sql()
        .execute(
            "UPDATE candidate SET checks = json_set(checks, '$[0].keyed', json(?1), '$[1].keyed', json(?1))
             WHERE unit IN (1, 2)",
            [r#"{"reads":["**"]}"#],
        )
        .unwrap();
    assert_eq!(keyed, 2);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    setup.settings.lands_in_stacks_of = 4;
    setup.settings.stacks_unkeyed_checks = false;
    let mut round = || {
        let of = lane::LanderOf::Branch;
        outcomes(&lane::land_queue(&mut setup, lane::serial, &of, Mode::Once).unwrap())
    };
    let rounds = [round(), round(), round()];
    assert_eq!(
        rounds,
        [
            vec![(2, "landed"), (1, "landed")],
            vec![(3, "landed")],
            vec![(4, "landed")]
        ]
    );
    let store = harness.store();
    let unchecked = lane::landed_unchecked(store.sql().unwrap()).unwrap();
    assert_eq!(unchecked.len(), 1, "{unchecked:?}");
    assert_eq!(unchecked[0].unit, UnitId(1));
    let above = format!("{}^", unchecked[0].checked_at);
    assert_eq!(
        support::git(&harness.origin, &["rev-parse", &above]),
        unchecked[0].commit
    );
}
