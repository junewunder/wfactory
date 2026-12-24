#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mining::{Kind, SentBack, sent_back};
use serde_json::{Value, json};
use store::Store;
use tracker::GATE_BASE_STEP;
use wf::Timestamp;

const GATE: &str = "gate";

struct Journal {
    state: tempfile::TempDir,
    store: Store,
    steps: i64,
}

impl Journal {
    fn of_units(units: usize) -> Journal {
        let state = tempfile::tempdir().unwrap();
        for unit in 1..=units {
            wf::add_unit(state.path(), &format!("Unit {unit}"), "", "issue").unwrap();
        }
        let store = Store::open(&state.path().join(wf::DATABASE_FILE), uuid::Uuid::nil()).unwrap();
        Journal {
            state,
            store,
            steps: 0,
        }
    }

    fn step(&mut self, unit: i64, kind: &str, commit: &str, result: &Value) {
        self.steps += 1;
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 1, ?1, ?3, ?4, 0)",
            rusqlite::params![self.steps, unit, kind, json!({"name": GATE, "commit": commit}).to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?2, ended_at = ?3 WHERE id = ?1",
            rusqlite::params![self.steps, result.to_string(), self.steps * 1000],
        )
        .unwrap();
    }

    fn fails(&mut self, unit: i64, tail: &str) {
        self.fails_check(unit, GATE, tail);
    }

    fn fails_check(&mut self, unit: i64, check: &str, tail: &str) {
        self.step(unit, "check", "own", &failed(check, tail));
    }

    fn since(&self, second: Option<i64>) -> SentBack {
        let read = Store::open_to_read(&self.state.path().join(wf::DATABASE_FILE)).unwrap();
        let steps = lane::failed_check_steps(read.sql().unwrap()).unwrap();
        let since = second.map(|second| Timestamp::from_second(second).unwrap());
        sent_back(&steps, since).unwrap()
    }

    fn rows(&self) -> Vec<(String, usize, usize)> {
        rows(&self.since(None))
    }
}

fn failed(check: &str, tail: &str) -> Value {
    json!({"check": check, "verdict": "fail", "exit": 1, "why": "exit 1", "output_tail": tail})
}

fn rows(found: &SentBack) -> Vec<(String, usize, usize)> {
    found
        .friction
        .iter()
        .map(|group| (group.title.clone(), group.units, group.failures))
        .collect()
}

fn row(title: &str, units: usize, failures: usize) -> (String, usize, usize) {
    (title.to_owned(), units, failures)
}

fn titles(tail: &str) -> Vec<String> {
    let mut journal = Journal::of_units(1);
    journal.fails(1, tail);
    journal
        .rows()
        .into_iter()
        .map(|(title, ..)| title)
        .collect()
}

fn clippy(message: &str, at: &str, lint: &str) -> String {
    format!(
        "error: {message}
  --> {at}
   |
12 |     made_up();
   |     ^^^^^^^^^
   |
   = help: for further information visit https://rust-lang.github.io/rust-clippy/rust-1.92.0/index.html#{lint}

error: could not compile `made-up` (lib) due to 1 previous error
Error: cargo clippy: cargo clippy found warnings
"
    )
}

#[test]
fn one_lint_in_three_units_is_one_group_above_one_test_a_unit_failed_five_times() {
    let mut journal = Journal::of_units(4);
    for _ in 0..5 {
        journal.fails(
            4,
            "Error: tests: 1 failed:\nfailed test: crates/a/tests/a.rs: a_test\n",
        );
    }
    for (unit, arguments, at) in [
        (1, "8/7", "crates/a/src/a.rs:12:5"),
        (2, "9/7", "crates/b/src/b.rs:140:1"),
        (3, "11/7", "xtask/src/main.rs:3:20"),
    ] {
        journal.fails(
            unit,
            &clippy(
                &format!("this function has too many arguments ({arguments})"),
                at,
                "too_many_arguments",
            ),
        );
    }
    journal.fails(
        3,
        &clippy(
            "this expression creates a reference which is immediately dereferenced by the compiler",
            "crates/a/src/a.rs:12:5",
            "needless_borrow",
        ),
    );
    assert_eq!(
        journal.rows(),
        [
            row("gate: lint clippy::too_many_arguments", 3, 3),
            row("gate: crates/a/tests/a.rs: a_test", 1, 5),
            row("gate: lint clippy::needless_borrow", 1, 1),
        ]
    );
    let found = journal.since(None);
    assert_eq!((found.units, found.failures, found.unrecognized), (4, 9, 0));
    assert!(
        found
            .friction
            .iter()
            .all(|group| group.kind == Kind::GateFailure
                && group.name.starts_with("gate-failure:"))
    );
}

#[test]
fn a_failure_with_no_telling_line_counts_as_unrecognized_under_its_own_check() {
    let mut journal = Journal::of_units(2);
    journal.fails(1, "something odd\n  error: said inside a line\n");
    journal.fails(2, "");
    journal.fails_check(
        2,
        "lint",
        "error: could not compile `a` (lib) due to 2 previous errors\n",
    );
    let found = journal.since(None);
    assert_eq!(
        rows(&found),
        [
            row("gate: unrecognized", 2, 2),
            row("lint: unrecognized", 1, 1)
        ]
    );
    assert_eq!(found.unrecognized, 3);
    assert!(found.friction.iter().all(|group| !group.recognized));
}

#[test]
fn a_step_with_no_verdict_a_pass_or_a_run_at_the_base_is_not_counted() {
    let mut journal = Journal::of_units(1);
    let tail = "error: made up\n";
    journal.step(
        1,
        "check",
        "own",
        &json!({"check": GATE, "verdict": "no_verdict", "why": "the job was lost", "output_tail": tail}),
    );
    journal.step(
        1,
        "check",
        "own",
        &json!({"check": GATE, "verdict": "pass"}),
    );
    assert_eq!(journal.since(None).failures, 0);

    journal.fails(1, tail);
    journal.step(1, GATE_BASE_STEP, "own", &json!({"base": "base"}));
    journal.step(1, "check", "base", &failed(GATE, tail));
    journal.fails(1, tail);
    assert_eq!(journal.rows(), [row("gate: error: made up", 1, 2)]);
}

#[test]
fn recorded_failure_names_are_used_over_the_output_and_meet_the_same_tests_read_from_it() {
    let mut journal = Journal::of_units(2);
    let mut named = failed(GATE, "error: something else\n");
    named["failures"] = json!(["a/tests/a.rs: takes_2", "a/tests/a.rs: takes_3"]);
    journal.step(1, "check", "own", &named);
    journal.fails(2, "failed test: a/tests/a.rs: takes_2\n");
    assert_eq!(
        journal.rows(),
        [
            row("gate: a/tests/a.rs: takes_2", 2, 2),
            row("gate: a/tests/a.rs: takes_3", 1, 1)
        ]
    );
}

#[test]
fn a_test_is_read_from_the_gates_list_or_else_from_cargos_and_a_flaky_one_is_not() {
    let sample = include_str!("../../../xtask/src/test_run/two_failed.txt");
    assert_eq!(
        titles(sample),
        [
            "gate: first/tests/first.rs: tests::first_made_up",
            "gate: second/tests/second.rs: second_made_up"
        ]
    );
    assert_eq!(
        titles("Error: tests: 2 failed:\na/tests/a.rs: a_test\nb/tests/b.rs: signal: 9\n"),
        [
            "gate: a/tests/a.rs: a_test",
            "gate: b/tests/b.rs: signal: 9"
        ]
    );
    assert_eq!(
        titles(
            "test a_test ... ok\ntest b_test ... FAILED\ntest src/lib.rs - made_up (line 12) ... FAILED\nerror: printed by a test\n\nfailures:\n    b_test\n    c_test\n    src/lib.rs - made_up (line 12)\n\ntest result: FAILED. 1 passed; 3 failed\n\nerror: test failed, to rerun pass `-p a`\nError: cargo test failed\n"
        ),
        ["gate: b_test", "gate: c_test", "gate: src/lib.rs - made_up"]
    );
}

#[test]
fn a_lint_is_known_by_its_note_and_later_errors_of_the_same_message_join_it() {
    let unused = |name: &str, note: &str| {
        format!("error: unused variable: `{name}`\n --> src/a.rs:1:1\n  |\n{note}\n")
    };
    let mut journal = Journal::of_units(3);
    journal.fails(1, &unused("later", ""));
    journal.fails(
        2,
        &unused(
            "first",
            "  = note: `-D unused-variables` implied by `-D warnings`\n",
        ),
    );
    journal.fails(
        3,
        &unused(
            "other",
            "  = note: `#[deny(unused_variables)]` on by default\n",
        ),
    );
    journal.fails(
        3,
        "error[E0308]: mismatched types\n --> src/a.rs:1:1\n\nerror: aborting due to 1 previous error\n",
    );
    let expected = [
        row("gate: lint unused_variables", 3, 3),
        row("gate: error[E0308]: mismatched types", 1, 1),
    ];
    assert_eq!(journal.rows(), expected);
    assert_eq!(
        rows(&journal.since(Some(4))),
        [row("gate: error[E0308]: mismatched types", 1, 1)]
    );
    journal.fails(1, &unused("again", ""));
    assert_eq!(
        rows(&journal.since(Some(5))),
        [row("gate: lint unused_variables", 1, 1)],
        "a period keeps the names the whole history gives"
    );
}

#[test]
fn a_gates_message_groups_whatever_paths_numbers_and_quoted_text_it_holds() {
    let long = |file: &str, title: &str, words: u32| {
        format!(
            "xtask check: docs lint\nError: docs lint: {file}: \"{title}\" is {words} words, over the 120 an entry may hold: cut it."
        )
    };
    let mut journal = Journal::of_units(2);
    journal.fails(1, &long("docs/harness.md", "An issue's end", 164));
    journal.fails(2, &long("AGENTS.md", "It's \\\"one\\\"", 121));
    assert_eq!(
        journal.rows(),
        [row(
            "gate: docs lint: <path>: <text> is <n> words, over the <n> an entry may hold: cut it.",
            2,
            2
        )]
    );
    assert_eq!(
        titles(
            "Error: cargo fmt: run cargo fmt --all\ncomment lint: no comments\n    a.rs:1\n\nCaused by:\n    x\n"
        ),
        [
            "gate: cargo fmt: run cargo fmt --all",
            "gate: comment lint: no comments"
        ]
    );
    assert_eq!(
        titles("error: v2 of 'a b' took 2.36s at abc1234, see https://a.test/x/1 and it's x86\n"),
        ["gate: error: v2 of <text> took <n> at <n>, see <path> and it's x86"]
    );
}

#[test]
fn a_failed_lint_counts_under_its_own_message_and_not_under_the_hint_after_it() {
    let sample = include_str!("../../../xtask/src/failed_lint.txt");
    assert_eq!(
        titles(sample),
        [
            "gate: docs lint: <path> is <n> words, over the <n> it may hold: it is read on every turn. Turn a rule into a check to make room."
        ],
        "the gate must end its error with a blank line before it says anything else: see told in xtask/src/main.rs"
    );
}

#[test]
fn a_step_with_no_exit_code_counts_under_the_reason_wf_recorded() {
    let mut journal = Journal::of_units(2);
    let over = |why: &str| json!({"check": GATE, "verdict": "fail", "exit": null, "why": why, "output_tail": "error: a\n"});
    journal.step(1, "check", "own", &over("ran past its limit of 30m"));
    let outside = |paths: &str| {
        over(&format!(
            "changed files outside what this unit may change: {paths}. Undo them"
        ))
    };
    journal.step(1, "check", "own", &outside("a/a.rs"));
    journal.step(2, "check", "own", &outside("a/b.rs, b/c.rs, Cargo.toml"));
    assert_eq!(
        journal.rows(),
        [
            row(
                "gate: changed files outside what this unit may change: <path>. Undo them",
                2,
                2
            ),
            row("gate: ran past its limit of <n>", 1, 1)
        ]
    );
}

#[test]
fn examples_show_the_line_as_printed_from_each_unit_before_a_second_of_one() {
    let mut journal = Journal::of_units(2);
    for number in 1..=6 {
        journal.fails(1, &format!("error: made up {number}\n"));
    }
    journal.fails(2, "error: made up 7\n");
    let found = journal.since(None);
    let shown: Vec<_> = found.friction[0]
        .examples
        .iter()
        .map(|example| (example.unit, example.step, example.line.as_deref().unwrap()))
        .collect();
    assert_eq!(
        shown,
        [
            (1, 1, "error: made up 1"),
            (2, 7, "error: made up 7"),
            (1, 2, "error: made up 2"),
            (1, 3, "error: made up 3"),
            (1, 4, "error: made up 4")
        ]
    );
    assert!(
        found
            .human()
            .contains("failed check steps: 7, units: 2, unrecognized: 0")
    );
}
