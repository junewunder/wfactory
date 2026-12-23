#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::ffi::OsString;

use proof::{Goal, GoalCheck, Side, goal_check};
use support::Fixture;

const COULD_NOT_TELL: u8 = 75;
const GIVE_NO_VERDICT: [u8; 3] = [75, 126, 127];

fn asked(fixture: &Fixture, script: &str) -> anyhow::Result<Goal> {
    let runs = fixture.dir.path().join("runs");
    let script = format!("echo run >> '{}'\n{script}", runs.display());
    asks(fixture, &["sh", "-c", &script].map(OsString::from))
}

fn asks(fixture: &Fixture, command: &[OsString]) -> anyhow::Result<Goal> {
    let before = fixture.state();
    let goal = goal_check(
        &fixture.root(),
        &GoalCheck {
            base: "base",
            command,
            show: |_| Ok(()),
        },
    );
    assert_eq!(fixture.state(), before, "the tree was not put back");
    goal
}

fn runs(fixture: &Fixture) -> usize {
    std::fs::read_to_string(fixture.dir.path().join("runs"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn changed() -> Fixture {
    Fixture::new(&[("src", "old")], &[("src", "new")])
}

#[test]
fn a_command_that_depends_on_the_change_judges_the_goal() {
    let fixture = changed();
    let goal = asked(&fixture, "grep -q new src || exit 3").unwrap();
    assert_eq!(goal, Goal::Judged { status_without: 3 });
    assert_eq!(goal.verdict(), 0);
    assert_eq!(runs(&fixture), 2);
}

#[test]
fn a_command_that_ignores_the_change_passes_without_it() {
    let fixture = changed();
    let goal = asked(&fixture, "exit 0").unwrap();
    assert_eq!(goal, Goal::PassesWithoutTheChange);
    assert_eq!(goal.verdict(), 1);
    assert!(goal.to_string().contains("passes without the change"));
    assert_eq!(runs(&fixture), 2);
}

#[test]
fn a_command_that_fails_on_the_candidate_is_not_run_again() {
    let fixture = changed();
    let goal = asked(&fixture, "exit 3").unwrap();
    assert_eq!(goal, Goal::FailsOnTheCandidate { status: 3 });
    assert_eq!(goal.verdict(), 1);
    assert!(goal.to_string().contains("fails on the candidate"));
    assert_eq!(runs(&fixture), 1);
}

#[test]
fn a_status_that_gives_no_verdict_is_never_a_failure_on_either_side() {
    let fixture = changed();
    for status in GIVE_NO_VERDICT {
        for (script, side) in [
            (format!("exit {status}"), Side::OnTheCandidate),
            (
                format!("grep -q new src || exit {status}"),
                Side::WithoutTheChange,
            ),
        ] {
            let goal = asked(&fixture, &script).unwrap();
            assert_eq!(goal, Goal::CouldNotTell { side, status });
            assert_eq!(goal.verdict(), COULD_NOT_TELL);
        }
    }
}

#[test]
fn a_command_the_change_adds_or_that_dies_without_it_gives_no_answer() {
    let fixture = Fixture::new(&[("src", "old")], &[("src", "new"), ("added", "exit 0\n")]);
    let goal = asked(&fixture, "test -e added || exit 127; . ./added").unwrap();
    assert_eq!(goal.verdict(), COULD_NOT_TELL);

    assert!(asked(&fixture, "grep -q new src || kill -9 $$").is_err());
    let absent = asks(&fixture, &["./absent".into()]).unwrap_err();
    assert!(format!("{absent:#}").contains("cannot start ./absent"));
}

#[test]
fn only_what_lies_in_a_tests_folder_stays_the_candidates() {
    let fixture = Fixture::new(
        &[
            ("src/lib.rs", "old"),
            ("gone", "old"),
            ("tests/kept", "old"),
        ],
        &[
            ("src/lib.rs", "new"),
            ("src/tests.rs", "new"),
            ("tests/kept", "new"),
            ("crates/a/tests/deep/added", "new"),
        ],
    );
    let goal = asked(
        &fixture,
        "grep -q new tests/kept && grep -q new crates/a/tests/deep/added || exit 127\ngrep -q new src/lib.rs && exit 0\ntest -e gone && test ! -e src/tests.rs || exit 127\nexit 3",
    )
    .unwrap();
    assert_eq!(goal, Goal::Judged { status_without: 3 });
}

#[test]
fn a_candidate_that_changed_only_tests_folders_passes_without_the_change_after_one_run() {
    let fixture = Fixture::new(&[("src", "same")], &[("src", "same"), ("tests/it", "new")]);
    let goal = asked(&fixture, "test -e tests/it").unwrap();
    assert_eq!(goal, Goal::PassesWithoutTheChange);
    assert_eq!(runs(&fixture), 1);
}
