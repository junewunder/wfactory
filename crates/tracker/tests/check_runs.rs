#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::Timestamp;
use rusqlite::params;
use store::Store;
use tracker::{CheckVerdict, Tracker};
use uuid::Uuid;

struct Runs {
    _dir: tempfile::TempDir,
    store: Store,
    seq: i64,
}

impl Runs {
    fn new() -> Runs {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        Tracker::new(&mut store)
            .add("checked", "", "unit", Timestamp::UNIX_EPOCH)
            .unwrap();
        Runs {
            _dir: dir,
            store,
            seq: 0,
        }
    }

    fn ran(&mut self, check: &str, commit: &str, verdict: &str, ended_at: i64) {
        self.ran_command(check, "x", commit, verdict, ended_at);
    }

    fn ran_command(
        &mut self,
        check: &str,
        command: &str,
        commit: &str,
        verdict: &str,
        ended_at: i64,
    ) {
        let input =
            format!(r#"{{"name":"{check}","command":["{command}", "arg"],"commit":"{commit}"}}"#);
        let result = format!(r#"{{"check":"{check}","tree":"t-{commit}","verdict":"{verdict}"}}"#);
        self.store
            .sql().unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, ?1, 'check', ?2, 0)",
                params![self.seq, input],
            )
            .unwrap();
        self.store
            .sql()
            .unwrap()
            .execute(
                "UPDATE effect SET result = ?1, ended_at = ?2 WHERE seq = ?3",
                params![result, ended_at, self.seq],
            )
            .unwrap();
        self.seq += 1;
    }

    fn latest(&mut self, newest_first: &[&str]) -> Vec<(String, CheckVerdict, String, u32)> {
        Tracker::new(&mut self.store)
            .latest_checks(newest_first.iter().copied())
            .unwrap()
            .into_iter()
            .map(|one| (one.check, one.verdict, one.commit, one.commits_back))
            .collect()
    }
}

#[test]
fn the_run_that_ended_last_at_a_commit_is_its_verdict_and_no_verdict_is_passed_over() {
    let mut runs = Runs::new();
    runs.ran("lint", "c1", "fail", 10);
    runs.ran("lint", "c1", "pass", 20);
    runs.ran("tests", "c1", "pass", 5);
    runs.ran("tests", "c2", "no_verdict", 30);
    let text = String::from;
    assert_eq!(
        runs.latest(&["c2", "c1"]),
        vec![
            (text("lint"), CheckVerdict::Pass, text("c1"), 1),
            (text("tests"), CheckVerdict::Pass, text("c1"), 1),
        ]
    );
    runs.ran("tests", "c2", "fail", 40);
    assert_eq!(
        runs.latest(&["c2", "c1"]),
        vec![
            (text("lint"), CheckVerdict::Pass, text("c1"), 1),
            (text("tests"), CheckVerdict::Fail, text("c2"), 0),
        ]
    );
}

#[test]
fn a_check_run_only_off_the_ancestry_is_not_listed() {
    let mut runs = Runs::new();
    runs.ran("tests", "elsewhere", "pass", 10);
    runs.ran("lint", "c1", "pass", 10);
    assert_eq!(
        runs.latest(&["c2", "c1"]),
        vec![(
            String::from("lint"),
            CheckVerdict::Pass,
            String::from("c1"),
            1
        )]
    );
    assert!(runs.latest(&[]).is_empty());
}

#[test]
fn a_verdict_at_a_commit_is_read_only_from_runs_of_the_same_check_and_command() {
    let mut runs = Runs::new();
    runs.ran_command("tests", "one", "c1", "fail", 10);
    runs.ran_command("tests", "two", "c1", "pass", 20);
    runs.ran_command("tests", "one", "c2", "pass", 30);
    runs.ran_command("tests", "one", "c1", "no_verdict", 40);
    let command = |name: &str| vec![name.to_owned(), String::from("arg")];
    let tracker = Tracker::new(&mut runs.store);
    assert_eq!(
        tracker.verdict_at("tests", &command("one"), "c1").unwrap(),
        Some(CheckVerdict::Fail)
    );
    assert_eq!(
        tracker.verdict_at("tests", &command("two"), "c1").unwrap(),
        Some(CheckVerdict::Pass)
    );
    assert_eq!(
        tracker
            .verdict_at("tests", &command("three"), "c1")
            .unwrap(),
        None
    );
    assert_eq!(
        tracker.verdict_at("lint", &command("one"), "c1").unwrap(),
        None
    );
}
