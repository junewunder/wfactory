#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::Timestamp;
use rusqlite::params;
use serde_json::json;
use store::Store;
use tracker::{CheckVerdict, CommitTree, Tracker, UnitId};
use uuid::Uuid;

struct Ran<'a> {
    check: &'a str,
    command: &'a str,
    commit: &'a str,
    tree: &'a str,
    verdict: &'a str,
    key: Option<&'a str>,
    ended_at: i64,
}

const SUITE: Ran<'_> = Ran {
    check: "tests",
    command: "one",
    commit: "head",
    tree: "files",
    verdict: "pass",
    key: None,
    ended_at: 10,
};

const MERGE: CommitTree<'_> = CommitTree {
    commit: "merge",
    tree: "files",
};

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
        self.ran_on(&Ran {
            check,
            command,
            commit,
            tree: &tree_of(commit),
            verdict,
            key: None,
            ended_at,
        });
    }

    fn ran_on(&mut self, ran: &Ran<'_>) {
        let mut input =
            json!({ "name": ran.check, "command": [ran.command, "arg"], "commit": ran.commit });
        let mut result = json!({ "check": ran.check, "tree": ran.tree, "verdict": ran.verdict });
        if let Some(key) = ran.key {
            input["reads"] = json!(["src/**"]);
            result["key"] = json!(key);
        }
        self.ended(&input, &result, ran.ended_at);
    }

    fn ended(&mut self, input: &serde_json::Value, result: &serde_json::Value, ended_at: i64) {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, ?1, 'check', ?2, 0)",
            params![self.seq, input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = ?2 WHERE seq = ?3",
            params![result.to_string(), ended_at, self.seq],
        )
        .unwrap();
        self.seq += 1;
    }

    fn latest(&mut self, newest_first: &[&str]) -> Vec<(String, CheckVerdict, String, u32)> {
        let trees: Vec<String> = newest_first.iter().map(|commit| tree_of(commit)).collect();
        let at = newest_first
            .iter()
            .zip(&trees)
            .map(|(commit, tree)| CommitTree { commit, tree });
        Tracker::new(&mut self.store)
            .latest_checks(at)
            .unwrap()
            .into_iter()
            .map(|one| (one.check, one.verdict, one.commit, one.commits_back))
            .collect()
    }

    fn at_merge(&mut self, command_name: &str) -> Option<CheckVerdict> {
        Tracker::new(&mut self.store)
            .verdict_at("tests", &command(command_name), MERGE, None)
            .unwrap()
    }

    fn at_merge_judging(&mut self, unit: i64) -> Option<CheckVerdict> {
        Tracker::new(&mut self.store)
            .verdict_at("tests", &command("one"), MERGE, Some(UnitId(unit)))
            .unwrap()
    }

    fn listed_at_merge(&mut self) -> Vec<(CheckVerdict, String, String, u32)> {
        let base = CommitTree {
            commit: "base",
            tree: "older files",
        };
        Tracker::new(&mut self.store)
            .latest_checks([MERGE, base])
            .unwrap()
            .into_iter()
            .map(|one| (one.verdict, one.commit, one.holds_at, one.commits_back))
            .collect()
    }
}

fn tree_of(commit: &str) -> String {
    format!("t-{commit}")
}

fn command(name: &str) -> Vec<String> {
    vec![name.to_owned(), String::from("arg")]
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
    let tree = tree_of("c1");
    let c1 = CommitTree {
        commit: "c1",
        tree: &tree,
    };
    let tracker = Tracker::new(&mut runs.store);
    let verdict = |check: &str, command_name: &str| {
        tracker
            .verdict_at(check, &command(command_name), c1, None)
            .unwrap()
    };
    assert_eq!(verdict("tests", "one"), Some(CheckVerdict::Fail));
    assert_eq!(verdict("tests", "two"), Some(CheckVerdict::Pass));
    assert_eq!(verdict("tests", "three"), None);
    assert_eq!(verdict("lint", "one"), None);
}

#[test]
fn a_verdict_counts_at_another_commit_with_the_same_tree_and_names_the_commit_it_ran_on() {
    let mut runs = Runs::new();
    runs.ran_on(&SUITE);
    assert_eq!(runs.at_merge("one"), Some(CheckVerdict::Pass));
    assert_eq!(
        runs.listed_at_merge(),
        [(
            CheckVerdict::Pass,
            String::from("head"),
            String::from("merge"),
            0
        )]
    );
}

#[test]
fn the_later_of_two_verdicts_on_one_tree_wins_and_a_run_with_no_verdict_never_counts() {
    let mut runs = Runs::new();
    runs.ran_on(&Ran {
        commit: "merge",
        verdict: "fail",
        ..SUITE
    });
    runs.ran_on(&Ran {
        ended_at: 20,
        ..SUITE
    });
    runs.ran_on(&Ran {
        commit: "other",
        verdict: "no_verdict",
        ended_at: 30,
        ..SUITE
    });
    assert_eq!(runs.at_merge("one"), Some(CheckVerdict::Pass));
    assert_eq!(runs.listed_at_merge()[0].0, CheckVerdict::Pass);
    runs.ran_on(&Ran {
        commit: "third",
        verdict: "fail",
        ended_at: 40,
        ..SUITE
    });
    assert_eq!(runs.at_merge("one"), Some(CheckVerdict::Fail));
    assert_eq!(runs.listed_at_merge()[0].1, "third");
}

#[test]
fn a_judged_units_own_run_counts_at_the_commit_it_ran_on_and_not_by_its_tree() {
    let mut runs = Runs::new();
    runs.ran_on(&Ran {
        verdict: "fail",
        ..SUITE
    });
    assert_eq!(runs.at_merge_judging(1), None);
    assert_eq!(runs.at_merge_judging(2), Some(CheckVerdict::Fail));
    runs.ran_on(&Ran {
        commit: "merge",
        ended_at: 5,
        ..SUITE
    });
    assert_eq!(runs.at_merge_judging(1), Some(CheckVerdict::Pass));
    assert_eq!(runs.at_merge_judging(2), Some(CheckVerdict::Fail));
}

#[test]
fn a_verdict_of_another_command_on_the_same_tree_is_not_taken() {
    let mut runs = Runs::new();
    runs.ran_on(&SUITE);
    assert_eq!(runs.at_merge("two"), None);
    runs.ran_on(&Ran {
        command: "two",
        commit: "base",
        tree: "older files",
        verdict: "fail",
        ended_at: 20,
        ..SUITE
    });
    assert_eq!(
        runs.listed_at_merge(),
        [(
            CheckVerdict::Fail,
            String::from("base"),
            String::from("base"),
            1
        )],
        "the check runs another command now, so its older command's pass on these files is not its verdict"
    );
}

#[test]
fn the_verdict_on_a_tree_is_the_latest_of_any_unit_and_never_matches_by_commit() {
    let mut runs = Runs::new();
    let on = |runs: &mut Runs, tree: &str| {
        Tracker::new(&mut runs.store)
            .verdict_on_tree("tests", &command("one"), tree)
            .unwrap()
            .map(|run| (run.verdict, run.unit, run.at.as_millisecond()))
    };
    runs.ran_on(&SUITE);
    assert_eq!(
        on(&mut runs, "files"),
        Some((CheckVerdict::Pass, UnitId(1), 10))
    );
    assert_eq!(on(&mut runs, "head"), None);
    runs.ran_on(&Ran {
        verdict: "fail",
        ended_at: 20,
        ..SUITE
    });
    assert_eq!(
        on(&mut runs, "files"),
        Some((CheckVerdict::Fail, UnitId(1), 20))
    );
    runs.ran_on(&Ran {
        key: Some("k1"),
        ended_at: 30,
        ..SUITE
    });
    assert_eq!(
        on(&mut runs, "files"),
        Some((CheckVerdict::Fail, UnitId(1), 20))
    );
}

#[test]
fn a_keyed_run_does_not_count_by_its_tree() {
    let mut runs = Runs::new();
    runs.ran_on(&Ran {
        key: Some("k1"),
        ..SUITE
    });
    assert_eq!(runs.at_merge("one"), None);
    assert!(runs.listed_at_merge().is_empty());
}

#[test]
fn a_check_of_what_changed_does_not_count_by_its_tree_since_it_depends_on_the_base() {
    let mut runs = Runs::new();
    runs.ended(
        &json!({ "may_change": ["src/**"], "base": "base", "commit": "head" }),
        &json!({ "check": "may change", "tree": "files", "verdict": "pass" }),
        10,
    );
    assert!(runs.listed_at_merge().is_empty());
}
