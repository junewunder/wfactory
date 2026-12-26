#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use lane::{
    Ask, Check, Clock, Cx, FinishedCheck, Judged, Keyed, Outcome, OwnerCheckRun, RunCheck, Said,
    Stop, UnsteadyTest, Verdict,
};
use os::Observed;
use support::owner_session::{GATE, NOTES, OwnerSession};
use support::{Harness, SessionPlan, exited, run_check};
use tracker::Tracker;

const RACES: &str = "test tests::races ... FAILED\n";
const RACES_AND_BREAKS: &str = "test tests::races ... FAILED\ntest tests::breaks ... FAILED\n";
const NOTED: &str = "Known to be unsteady";
const FACTORYS_GATE: &str = "factorys-gate";
const COULD_NOT_RUN: i32 = 127;

struct Prints {
    text: String,
    code: i32,
    edits_the_files: bool,
}

fn prints(text: impl Into<String>, code: i32) -> Prints {
    Prints {
        text: text.into(),
        code,
        edits_the_files: false,
    }
}

fn passes() -> Prints {
    prints("test tests::races ... ok\n", 0)
}

fn in_turn(harness: &Harness, command: &str, runs: impl IntoIterator<Item = Prints>) {
    let left: VecDeque<Prints> = runs.into_iter().collect();
    let left = Arc::new(Mutex::new(left));
    harness.check_does(command, move |spec| {
        let run = left.lock().unwrap().pop_front().unwrap();
        std::fs::write(&spec.output, run.text).unwrap();
        if run.edits_the_files {
            std::fs::write(spec.dir.join("edited.txt"), "while it ran\n").unwrap();
        }
        vec![exited(run.code)]
    });
}

fn ends(session: &mut OwnerSession<'_>) -> FinishedCheck {
    session.harness.clock.advance(SignedDuration::from_mins(1));
    match session.runs() {
        OwnerCheckRun::Ended(finished) => finished,
        other => panic!("{other:?}"),
    }
}

fn fails(session: &mut OwnerSession<'_>) -> FinishedCheck {
    let finished = ends(session);
    assert!(
        matches!(finished.judged, Judged::Fail { .. }),
        "{finished:?}"
    );
    finished
}

fn seen_where_it_passed(tests: &[UnsteadyTest]) -> Vec<(&str, u32, Timestamp)> {
    tests
        .iter()
        .filter_map(|test| {
            let seen = test.failed_where_the_check_passed?;
            Some((test.name.as_str(), seen.times, seen.last_at))
        })
        .collect()
}

fn a_gate_passed_that_ran_twice(harness: &Harness, tests: &[&str]) -> Timestamp {
    harness.check_ends(FACTORYS_GATE, vec![exited(0)]);
    let gate = run_check(FACTORYS_GATE, FACTORYS_GATE);
    let OwnerCheckRun::Ended(passed) =
        OwnerSession::new(harness, &harness.root, "the-factory", gate).restarts()
    else {
        panic!("the gate did not end");
    };
    let named = tests.iter().copied().map(String::from).collect();
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    assert!(
        tracker
            .keep_flaky_tests(passed.job, None, &named, harness.clock.now())
            .unwrap()
    );
    harness.clock.now()
}

#[test]
fn a_test_that_failed_where_the_check_then_passed_is_noted_when_it_fails_on_other_files() {
    let harness = Harness::new();
    in_turn(
        &harness,
        GATE,
        [prints(RACES, 1), passes(), prints(RACES_AND_BREAKS, 1)],
    );
    let mut session = OwnerSession::of(&harness);
    let first = fails(&mut session);
    let failed_at = harness.clock.now();
    assert_eq!(first.unsteady, []);
    assert!(!first.in_words().contains(NOTED));
    assert_eq!(ends(&mut session).judged, Judged::Pass);

    session.writes(NOTES, "other files\n");
    let third = fails(&mut session);
    assert_eq!(
        seen_where_it_passed(&third.unsteady),
        [("tests::races", 1, failed_at)],
        "tests::breaks has no such record, and is called nothing"
    );
    let said = third.in_words();
    assert!(said.starts_with("the check gate failed: exit 1."), "{said}");
    assert!(
        said.contains(&format!(
            "Known to be unsteady, from the record of earlier runs:\n- tests::races: failed once on files this check also passed on, last at {failed_at}\nThe check is still failed. Where such a test covers files this change touches, a rerun settles nothing about the change.\nThe output ends:\n"
        )),
        "{said}"
    );
    assert_eq!(session.started(), 3, "nothing is run again by itself");
}

fn works_fails_in(binaries: &[&str]) -> Prints {
    let printed: String = binaries
        .iter()
        .map(|binary| {
            format!(
                "     Running tests/{binary}.rs (target/debug/deps/{binary}-0123456789abcdef)\n\nrunning 1 test\ntest tests::works ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n\n"
            )
        })
        .collect();
    prints(printed, 1)
}

#[test]
fn of_two_failed_tests_of_one_name_only_the_one_with_a_record_is_noted_and_by_its_binary() {
    for order in [["a", "b"], ["b", "a"]] {
        let harness = Harness::new();
        in_turn(
            &harness,
            GATE,
            [works_fails_in(&["b"]), passes(), works_fails_in(&order)],
        );
        let mut session = OwnerSession::of(&harness);
        fails(&mut session);
        ends(&mut session);
        session.writes(NOTES, "other files\n");
        let said = fails(&mut session).in_words();
        let (_, noted) = said.split_once(NOTED).expect("a note");
        assert!(
            noted.contains("\n- tests::works in tests/b.rs (")
                && noted.contains(": failed once on"),
            "{order:?}: {said}"
        );
        assert_eq!(noted.matches("\n- tests::works").count(), 1, "{said}");
    }
}

#[test]
fn each_of_two_failed_tests_of_one_name_is_noted_when_both_have_a_record() {
    let harness = Harness::new();
    let both = || works_fails_in(&["a", "b"]);
    in_turn(&harness, GATE, [both(), passes(), both()]);
    let mut session = OwnerSession::of(&harness);
    fails(&mut session);
    ends(&mut session);
    session.writes(NOTES, "other files\n");
    let said = fails(&mut session).in_words();
    for binary in ["a", "b"] {
        assert!(
            said.contains(&format!("\n- tests::works in tests/{binary}.rs (")),
            "{said}"
        );
    }
}

#[test]
fn a_failure_an_edit_repaired_is_never_called_unsteady() {
    let harness = Harness::new();
    in_turn(
        &harness,
        GATE,
        [prints(RACES, 1), passes(), prints(RACES, 1)],
    );
    let mut session = OwnerSession::of(&harness);
    fails(&mut session);
    session.writes(NOTES, "repaired\n");
    assert_eq!(ends(&mut session).judged, Judged::Pass);
    session.writes(NOTES, "broken again\n");
    assert_eq!(fails(&mut session).unsteady, []);
}

#[test]
fn a_failure_on_files_that_passed_before_is_noted_at_once_and_each_one_is_counted() {
    let harness = Harness::new();
    in_turn(
        &harness,
        GATE,
        [passes(), prints(RACES, 1), prints(RACES, 1)],
    );
    let mut session = OwnerSession::of(&harness);
    ends(&mut session);
    for times in [1, 2] {
        let OwnerCheckRun::Ended(failed) = session.restarts() else {
            panic!("the check did not end");
        };
        let now = harness.clock.now();
        assert_eq!(
            seen_where_it_passed(&failed.unsteady),
            [("tests::races", times, now)]
        );
        harness.clock.advance(SignedDuration::from_mins(1));
    }
}

#[test]
fn a_run_with_no_verdict_counts_neither_as_a_pass_nor_as_a_failure() {
    for (first, second) in [
        (prints(RACES, 1), prints("", COULD_NOT_RUN)),
        (prints(RACES, COULD_NOT_RUN), passes()),
    ] {
        let harness = Harness::new();
        in_turn(&harness, GATE, [first, second, prints(RACES, 1)]);
        let mut session = OwnerSession::of(&harness);
        ends(&mut session);
        ends(&mut session);
        session.writes(NOTES, "other files\n");
        assert_eq!(fails(&mut session).unsteady, []);
    }
}

#[test]
fn a_failure_whose_files_changed_while_it_ran_is_on_no_files_a_pass_can_match() {
    let harness = Harness::new();
    let edited = Prints {
        edits_the_files: true,
        ..prints(RACES, 1)
    };
    in_turn(&harness, GATE, [edited, passes(), prints(RACES, 1)]);
    let mut session = OwnerSession::of(&harness);
    fails(&mut session);
    std::fs::remove_file(harness.root.join("edited.txt")).unwrap();
    assert_eq!(ends(&mut session).judged, Judged::Pass);
    session.writes(NOTES, "other files\n");
    assert_eq!(fails(&mut session).unsteady, []);
}

#[test]
fn a_test_passing_gates_had_to_run_twice_is_noted_with_how_often_and_when_last() {
    let harness = Harness::new();
    in_turn(&harness, GATE, [prints(RACES_AND_BREAKS, 1)]);
    a_gate_passed_that_ran_twice(&harness, &["tests::races"]);
    harness.clock.advance(SignedDuration::from_hours(1));
    let last_at = a_gate_passed_that_ran_twice(&harness, &["tests::races", "tests::another"]);
    let failed = fails(&mut OwnerSession::of(&harness));
    let said = failed.in_words();
    assert!(
        said.contains(&format!(
            "\n- tests::races: a test of this name failed and then passed alone twice in gates that passed, last at {last_at}\nThe check is still failed."
        )),
        "{said}"
    );
    assert!(!said.contains("tests::another") && failed.unsteady.len() == 1);
}

#[test]
fn a_long_note_says_how_many_it_leaves_out_and_the_answer_keeps_its_size() {
    let harness = Harness::new();
    let names: Vec<String> = (0..40)
        .map(|number| format!("tests::races_{number}"))
        .collect();
    let printed: String = names
        .iter()
        .map(|name| format!("test {name} ... FAILED\n"))
        .chain([String::from("and more\n").repeat(1_000)])
        .collect();
    harness.check_does(GATE, move |spec| {
        std::fs::write(&spec.output, &printed).unwrap();
        vec![exited(1)]
    });
    let all: Vec<&str> = names.iter().map(String::as_str).collect();
    a_gate_passed_that_ran_twice(&harness, &all);
    let said = fails(&mut OwnerSession::of(&harness)).in_words();
    let (_, answer) = said.split_once('\n').unwrap();
    assert!(answer.len() <= 4000, "{}", answer.len());
    let noted = said.matches("passed alone once").count();
    let left_out = format!("and {} more with such a record\n", names.len() - noted);
    assert!(noted > 0 && said.contains(&left_out), "{said}");
    assert!(said.contains("a rerun settles nothing") && said.ends_with("and more\n"));
}

const SUITE: &str = "suite";
const GIB: u64 = 1 << 30;

fn session_then_gate(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    let stricter = RunCheck {
        memory_max: Some(GIB),
        ..run_check(SUITE, SUITE)
    };
    session_then(cx, unit, stricter)
}

fn keyed_suite() -> RunCheck {
    RunCheck {
        keyed: Some(Keyed::reads([support::GREETING]).unwrap()),
        ..run_check(SUITE, SUITE)
    }
}

fn session_then_keyed_gate(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    session_then(cx, unit, keyed_suite())
}

fn keyed_gate_on(harness: &Harness, greeting: &str) -> Verdict {
    harness.clock.advance(SignedDuration::from_mins(1));
    let claim = harness.claim("write the greeting");
    harness.plan(SessionPlan::done(greeting));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("write it")).unwrap()
    else {
        panic!("not done");
    };
    cx.check(&workspace, &candidate, &[Check::Run(keyed_suite())])
        .unwrap()
}

fn keyed_gate_fails_on(harness: &Harness, greeting: &str) -> String {
    match keyed_gate_on(harness, greeting) {
        Verdict::Fail(findings) => findings.to_string(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_keyed_gate_check_notes_a_test_that_failed_and_then_passed_under_one_key() {
    let harness = Harness::new();
    in_turn(
        &harness,
        SUITE,
        [prints(RACES, 1), passes(), prints(RACES_AND_BREAKS, 1)],
    );
    assert!(!keyed_gate_fails_on(&harness, "one").contains(NOTED));
    let failed_at = harness.clock.now();
    let passed = keyed_gate_on(&harness, "one");
    assert!(matches!(passed, Verdict::Pass(_)), "{passed:?}");
    let said = keyed_gate_fails_on(&harness, "two");
    assert!(
        said.contains(&format!(
            "earlier runs:\n- tests::races: failed once on files this check also passed on, last at {failed_at}\nThe check is still failed."
        )),
        "{said}"
    );
}

#[test]
fn a_keyed_gate_check_that_passed_only_under_another_key_calls_nothing_unsteady() {
    for last in ["one", "three"] {
        let harness = Harness::new();
        in_turn(
            &harness,
            SUITE,
            [prints(RACES, 1), passes(), prints(RACES, 1)],
        );
        keyed_gate_fails_on(&harness, "one");
        let passed = keyed_gate_on(&harness, "two");
        assert!(matches!(passed, Verdict::Pass(_)), "{passed:?}");
        let said = keyed_gate_fails_on(&harness, last);
        assert!(!said.contains(NOTED), "{last}: {said}");
    }
}

fn session_then(cx: &mut Cx<'_>, unit: &tracker::Unit, gate: RunCheck) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ask = Ask {
        may_run: vec![run_check(SUITE, SUITE)],
        ..support::ask(&unit.body)
    };
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask)? else {
        panic!("not done");
    };
    match cx.check(&workspace, &candidate, &[Check::Run(gate)])? {
        Verdict::Fail(findings) => Ok(Outcome::Cant {
            why: findings.to_string(),
        }),
        other => panic!("{other:?}"),
    }
}

fn gate_said_after(session_runs: [Prints; 2]) -> (Harness, String) {
    let harness = Harness::new();
    in_turn(
        &harness,
        SUITE,
        session_runs.into_iter().chain([prints(RACES, 1)]),
    );
    harness.plan(SessionPlan {
        runs_checks: vec![String::from(SUITE); 2],
        ..SessionPlan::done("hello, world")
    });
    let said = gate_failure_of(&harness, session_then_gate);
    (harness, said)
}

fn gate_failure_of(
    harness: &Harness,
    program: fn(&mut Cx<'_>, &tracker::Unit) -> Result<Outcome, Stop>,
) -> String {
    harness.os.on_stop(|_| Some(Observed::Absent));
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let settled = lane::run(&mut setup, program, &claim);
    let Ok(Outcome::Cant { why }) = settled.ended else {
        panic!("{settled:?}");
    };
    why
}

#[test]
fn a_keyed_gate_check_notes_what_passing_gates_had_to_run_twice() {
    let harness = Harness::new();
    in_turn(&harness, SUITE, [prints(RACES, 1)]);
    a_gate_passed_that_ran_twice(&harness, &["tests::races"]);
    harness.plan(SessionPlan::done("hello, world"));
    let said = gate_failure_of(&harness, session_then_keyed_gate);
    assert!(
        said.contains("- tests::races: a test of this name failed and then passed alone once"),
        "{said}"
    );
}

#[test]
fn the_gates_own_failure_counts_and_carries_the_note_to_the_next_session() {
    let (harness, said) = gate_said_after([prints(RACES, 1), passes()]);
    assert!(
        said.starts_with("the check suite failed (exit 1):\n"),
        "{said}"
    );
    assert!(
        said.contains("- tests::races: failed twice on files this check also passed on"),
        "{said}"
    );
    let answers = harness.check_answers.lock().unwrap();
    assert!(!answers[0].in_words().contains(NOTED), "{answers:?}");
}

#[test]
fn a_unit_sessions_failure_whose_files_changed_while_it_ran_is_not_counted() {
    let edited = Prints {
        edits_the_files: true,
        ..prints(RACES, 1)
    };
    let (_, said) = gate_said_after([edited, passes()]);
    assert!(
        said.contains("- tests::races: failed once on files this check also passed on"),
        "only the gate's own failure is on the files the check passed on: {said}"
    );
}
