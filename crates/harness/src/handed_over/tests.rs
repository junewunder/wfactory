#![allow(clippy::unwrap_used)]

use wf::{Tracker, Value, json};

use super::*;

const HOUR_NS: i64 = 3_600_000_000_000;
const MINUTE_MS: i64 = 60_000;

struct Journal {
    _dir: tempfile::TempDir,
    store: Store,
    now: Timestamp,
}

impl Journal {
    fn new() -> Journal {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(wf::DATABASE_FILE);
        Journal {
            store: Store::open(&path, uuid::Uuid::from_u128(1)).unwrap(),
            _dir: dir,
            now: Timestamp::from_second(1_800_000_000).unwrap(),
        }
    }

    fn unit(&mut self, minutes_ago: i64, steps: &[(&str, Value, Value)]) {
        let unit = Tracker::new(&mut self.store)
            .add("Say hello", "", "issue", self.now)
            .unwrap();
        let start = self.now.as_millisecond() - minutes_ago * MINUTE_MS;
        for (seq, (kind, input, result)) in (0_i64..).zip(steps) {
            let at = start + seq * MINUTE_MS;
            self.sql(
                "INSERT INTO effect(unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, ?2, ?3, ?4, ?5)",
                (unit.0, seq, *kind, input.to_string(), at),
            );
            self.sql(
                "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = last_insert_rowid()",
                (result.to_string(), at),
            );
        }
    }

    fn job(&self, id: i64, tag: &str, hours: i64) {
        let ended = self.now.as_millisecond() - MINUTE_MS;
        self.sql(
            "INSERT INTO job (id, name, tag, state, spec, launched_at, ended_at, ending)
             VALUES (?1, ?1, ?2, 'exited', json_object('command', json_array('c')), ?3, ?3, json_object('ended', 'exited', 'code', 0, 'cpu_ns', ?4))",
            (id, tag, ended, hours * HOUR_NS),
        );
    }

    fn sql(&self, sql: &str, params: impl rusqlite::Params) {
        self.store.sql().unwrap().execute(sql, params).unwrap();
    }

    fn report(&self, merges: &MergeChecks) -> Value {
        let since = self.now - SignedDuration::from_hours(1);
        let report =
            Report::read(self.store.sql().unwrap(), merges, Some(since), self.now).unwrap();
        assert!(report.human().contains("chosen tests"));
        serde_json::to_value(report).unwrap()
    }
}

fn gathered(assignment: &Value) -> (&'static str, Value, Value) {
    (
        "gather",
        json!({"name": ASSIGNMENT}),
        json!({"gathered": "content", "content": assignment.to_string()}),
    )
}

fn done() -> (&'static str, Value, Value) {
    (SESSION_STEP, json!({}), json!({"said": "done"}))
}

fn chose(file: &str) -> (&'static str, Value, Value) {
    let chosen =
        json!({"targets": [{"target": "-p a --test t", "file": file}], "why": "it covers it"});
    (
        OBSERVE_STEP,
        json!({"name": OBSERVED}),
        json!({"observed": "value", "value": chosen}),
    )
}

fn checked() -> (&'static str, Value, Value) {
    (
        lane::CHECK_STEP,
        json!({"name": "a_check"}),
        json!({"verdict": "pass"}),
    )
}

fn opened(number: i64) -> (&'static str, Value, Value) {
    (PULL_REQUEST_STEP, json!({}), json!({"number": number}))
}

fn sent_back_over(file: &str) -> (&'static str, Value, Value) {
    let found = format!(
        "### The check {STACK_LANDER_STATUS} failed (link)\n\n```text\nError: tests: 1 failed:\n{FAILED_TEST}{file}: shouts\n```"
    );
    (FINDINGS_STEP, json!({}), json!(found))
}

const TWO_FAILED: &str = include_str!("../../../../xtask/src/test_run/two_failed.txt");
const BESIDE_A_CRASH: &str = include_str!("../../../../xtask/src/test_run/beside_a_crash.txt");

#[test]
fn whatever_the_gate_lists_as_failed_is_found_beside_a_crash_or_a_doc_test_too() {
    let [first, second, killed] = [
        "first/tests/first.rs",
        "second/tests/second.rs",
        "killed/tests/killed.rs",
    ];
    assert_eq!(
        failed_in(TWO_FAILED),
        [FailedIn::File(second), FailedIn::File(first)]
    );
    let beside_a_lint = BESIDE_A_CRASH.replace("Error: tests:", "Error: comment lint: no\ntests:");
    for printed in [BESIDE_A_CRASH, &beside_a_lint] {
        let commented = format!("```text\n{printed}```\n\nmore: words");
        assert_eq!(
            failed_in(&commented),
            [
                FailedIn::File(first),
                FailedIn::File(killed),
                FailedIn::ADocTest
            ]
        );
    }
    let refused = TWO_FAILED.replace(
        "2 failed:",
        "3 failed:\nrefused: killed/tests/killed.rs: starts too many services: 6",
    );
    assert_eq!(
        failed_in(&refused),
        [killed, second, first].map(FailedIn::File)
    );
    let (_, cut) = TWO_FAILED.split_once("2 failed:").unwrap();
    assert_eq!(
        failed_in(cut),
        [FailedIn::File(second), FailedIn::File(first)]
    );
    assert_eq!(failed_in("Error: tests: the tests do not build\n"), []);
}

#[test]
fn a_crash_is_left_out_unless_its_executable_was_chosen_and_a_doc_test_always_is() {
    let chosen = BTreeSet::from([String::from("a/tests/t.rs")]);
    for (failed, left_out) in [
        (FailedIn::File("a/tests/t.rs"), false),
        (FailedIn::File("b/tests/killed.rs"), true),
        (FailedIn::ADocTest, true),
    ] {
        assert_eq!(failed.was_left_out_of(&chosen), left_out, "{failed:?}");
    }
}

fn landed(number: i64) -> (&'static str, Value, Value) {
    (
        PULL_REQUEST_LANDED_STEP,
        json!({"number": number}),
        json!("merge"),
    )
}

#[test]
fn each_side_has_its_own_landings_failures_and_hours_and_a_merge_check_is_shared_out() {
    let mut journal = Journal::new();
    let choosing = json!({"checkedBy": "chosen_tests"});
    journal.unit(
        30,
        &[
            gathered(&choosing),
            done(),
            chose("a/tests/t.rs"),
            checked(),
            opened(7),
            sent_back_over("a/tests/t.rs"),
            sent_back_over("b/tests/left_out.rs"),
            done(),
            chose("b/tests/left_out.rs"),
            sent_back_over("b/tests/left_out.rs"),
            landed(7),
        ],
    );
    journal.unit(
        40,
        &[
            gathered(&json!({})),
            done(),
            checked(),
            opened(8),
            sent_back_over("c/tests/any.rs"),
            landed(8),
        ],
    );
    journal.unit(300, &[gathered(&choosing), done(), opened(9), landed(9)]);
    journal.job(1, "t1.a1.s3", 2);
    journal.job(2, "t2.a1.s2", 5);
    journal.job(3, "t1.a1.s1", 100);
    journal.job(4, &format!("{STACK_GATE_TAG}both:0"), 4);
    journal.job(5, &format!("{STACK_GATE_TAG}run1:one:0"), 3);
    journal.job(6, &format!("{STACK_GATE_TAG}branch:0"), 1);
    let merges = MergeChecks::from([
        (String::from("both"), vec![7, 8]),
        (String::from("one"), vec![7]),
        (String::from("branch"), Vec::new()),
    ]);
    let report = journal.report(&merges);
    assert_eq!(
        report["sides"],
        json!([
            {
                "checked_by": "whole_check",
                "landed": 1,
                "median_commit_to_landing_ms": 4 * MINUTE_MS,
                "sent_back": 1,
                "sent_back_on_a_test_left_out": 0,
                "left_out_per_landed_change": 0.0,
                "unit_hours_per_landed_change": 5.0,
                "merge_hours_per_landed_change": 2.0,
            },
            {
                "checked_by": "chosen_tests",
                "landed": 1,
                "median_commit_to_landing_ms": 3 * MINUTE_MS,
                "sent_back": 3,
                "sent_back_on_a_test_left_out": 1,
                "left_out_per_landed_change": 1.0,
                "unit_hours_per_landed_change": 2.0,
                "merge_hours_per_landed_change": 5.0,
            },
        ])
    );
    assert_eq!(report["merge_hours_on_neither_side"], 1.0);
}

fn picked(arm: &str) -> (&'static str, Value, Value) {
    let pick = json!({"arm": arm, "second": "minimal", "share_set": 50, "share": 50});
    (
        OBSERVE_STEP,
        json!({"name": crate::second_arm::OBSERVED}),
        json!({"observed": "value", "value": pick}),
    )
}

#[test]
fn a_unit_whose_arm_was_picked_for_arm_compare_is_on_neither_side() {
    let whole = json!({});
    let choosing = json!({"checkedBy": "chosen_tests"});
    let mut journal = Journal::new();
    let mut lands = |number: i64, way: &Value, arm: Option<&str>| {
        let steps: Vec<_> = arm
            .map(picked)
            .into_iter()
            .chain([
                gathered(way),
                done(),
                checked(),
                opened(number),
                sent_back_over("a/tests/any.rs"),
                landed(number),
            ])
            .collect();
        journal.unit(30, &steps);
    };
    lands(1, &whole, None);
    lands(2, &choosing, None);
    lands(3, &whole, Some("minimal"));
    lands(4, &whole, Some(crate::arm::CURRENT));
    lands(5, &choosing, Some("minimal"));
    for unit in 1..=5 {
        journal.job(unit, &format!("t{unit}.a1.s2"), 2);
    }
    journal.job(6, &format!("{STACK_GATE_TAG}all:0"), 10);
    let merges = MergeChecks::from([(String::from("all"), vec![1, 2, 3, 4, 5])]);
    let report = journal.report(&merges);
    for side in report["sides"].as_array().unwrap() {
        for (figure, wanted) in [
            ("landed", json!(1)),
            ("sent_back", json!(1)),
            ("unit_hours_per_landed_change", json!(2.0)),
            ("merge_hours_per_landed_change", json!(2.0)),
        ] {
            assert_eq!(side[figure], wanted, "{figure}: {report:#}");
        }
    }
    assert_eq!(report["merge_hours_on_neither_side"], 6.0, "{report:#}");
    assert_eq!(report["landed_for_arm_compare"], 3, "{report:#}");
}
