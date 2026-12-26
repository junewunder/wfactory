#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::Timestamp;
use rusqlite::params;
use serde_json::json;
use store::Store;
use tracker::{CheckVerdict, CommitTree, OnTree, Tracker, UnitId};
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
            .map(|one| {
                (
                    one.check,
                    one.verdict.unwrap(),
                    one.commit,
                    one.commits_back,
                )
            })
            .collect()
    }

    fn no_verdict_since(&mut self, newest_first: &[CommitTree<'_>]) -> Option<(String, u32, i64)> {
        let listed = Tracker::new(&mut self.store)
            .latest_checks(newest_first.iter().copied())
            .unwrap();
        let [only] = listed.as_slice() else {
            panic!("one check is listed: {listed:?}");
        };
        assert!(only.verdict.is_some(), "{only:?}");
        only.no_verdict_since.as_ref().map(|run| {
            (
                run.commit.clone(),
                run.commits_back,
                run.at.as_millisecond(),
            )
        })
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
            .map(|one| {
                (
                    one.verdict.unwrap(),
                    one.commit,
                    one.holds_at,
                    one.commits_back,
                )
            })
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
            .verdict_on_tree("tests", &command("one"), OnTree::in_any_checkout(tree))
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
fn the_last_failure_on_a_tree_is_still_found_behind_a_later_pass() {
    let mut runs = Runs::new();
    let failed_at = |runs: &mut Runs, tree: &str| {
        Tracker::new(&mut runs.store)
            .failure_on_tree("tests", &command("one"), OnTree::in_any_checkout(tree))
            .unwrap()
            .map(|run| run.at.as_millisecond())
    };
    runs.ran_on(&SUITE);
    assert_eq!(failed_at(&mut runs, "files"), None);
    for (verdict, ended_at) in [("fail", 20), ("fail", 30), ("pass", 40)] {
        runs.ran_on(&Ran {
            verdict,
            ended_at,
            ..SUITE
        });
    }
    assert_eq!(failed_at(&mut runs, "files"), Some(30));
    assert_eq!(failed_at(&mut runs, "head"), None);
}

#[test]
fn a_run_with_other_submodules_checked_out_neither_answers_nor_hides_one_with_the_same() {
    let mut runs = Runs::new();
    let ended = |runs: &mut Runs, files: Option<&str>, verdict: &str, at: i64| {
        let mut result = json!({ "check": "tests", "tree": "files", "verdict": verdict });
        if let Some(files) = files {
            result["files"] = json!(files);
        }
        let input = json!({ "name": "tests", "command": command("one"), "commit": "head" });
        runs.ended(&input, &result, at);
    };
    let same = OnTree {
        tree: "files",
        files: Some("files+all"),
    };
    let latest = |runs: &mut Runs, on: OnTree<'_>| {
        Tracker::new(&mut runs.store)
            .verdict_on_tree("tests", &command("one"), on)
            .unwrap()
            .map(|run| (run.verdict, run.at.as_millisecond()))
    };
    ended(&mut runs, None, "pass", 10);
    assert_eq!(latest(&mut runs, same), None, "not known to be the same");
    ended(&mut runs, Some("files+all"), "pass", 20);
    ended(&mut runs, Some("files+none"), "pass", 30);
    ended(&mut runs, Some("files+none"), "fail", 40);
    assert_eq!(latest(&mut runs, same), Some((CheckVerdict::Pass, 20)));
    assert_eq!(
        latest(&mut runs, OnTree::in_any_checkout("files")),
        Some((CheckVerdict::Fail, 40))
    );
    ended(&mut runs, None, "fail", 50);
    assert_eq!(
        latest(&mut runs, same),
        Some((CheckVerdict::Fail, 50)),
        "a failure that may be on the same files counts"
    );
}

#[test]
fn a_step_that_took_an_earlier_pass_does_not_hide_a_failure_on_the_tree_since_that_pass() {
    for reuse in ["reused_from", "reused_session_run"] {
        let mut runs = Runs::new();
        runs.ran_on(&SUITE);
        runs.ran_on(&Ran {
            verdict: "fail",
            ended_at: 20,
            ..SUITE
        });
        runs.ended(
            &json!({ "name": "tests", "command": command("one"), "commit": "head" }),
            &json!({ "check": "tests", "tree": "files", "verdict": "pass", reuse: 1 }),
            30,
        );
        let latest = Tracker::new(&mut runs.store)
            .verdict_on_tree("tests", &command("one"), OnTree::in_any_checkout("files"))
            .unwrap()
            .unwrap();
        assert_eq!(latest.verdict, CheckVerdict::Fail, "{reuse}");
    }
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

const HISTORY: [CommitTree<'_>; 3] = [
    CommitTree {
        commit: "c3",
        tree: "t-c3",
    },
    CommitTree {
        commit: "c2",
        tree: "t-c2",
    },
    CommitTree {
        commit: "c1",
        tree: "t-c1",
    },
];

#[test]
fn only_the_newest_run_with_no_verdict_since_the_verdict_shown_is_named() {
    let mut runs = Runs::new();
    runs.ran("tests", "c1", "no_verdict", 5);
    runs.ran("tests", "c2", "no_verdict", 6);
    runs.ran("tests", "c2", "pass", 10);
    assert_eq!(runs.no_verdict_since(&HISTORY), None);
    runs.ran("tests", "c1", "no_verdict", 15);
    assert_eq!(
        runs.no_verdict_since(&HISTORY),
        None,
        "a run on an older commit than the verdict says nothing newer"
    );
    runs.ran("tests", "c2", "no_verdict", 20);
    assert_eq!(
        runs.no_verdict_since(&HISTORY),
        Some((String::from("c2"), 1, 20))
    );
    runs.ran("tests", "c3", "no_verdict", 30);
    runs.ran("tests", "c3", "no_verdict", 40);
    assert_eq!(
        runs.no_verdict_since(&HISTORY),
        Some((String::from("c3"), 0, 40))
    );
    runs.ran("tests", "c3", "fail", 50);
    assert_eq!(runs.no_verdict_since(&HISTORY), None);
}

#[test]
fn a_check_with_only_runs_without_a_verdict_does_not_hide_an_older_verdict_of_another() {
    let mut runs = Runs::new();
    runs.ran("lint", "c3", "no_verdict", 10);
    runs.ran("tests", "c1", "pass", 5);
    let listed: Vec<_> = Tracker::new(&mut runs.store)
        .latest_checks(HISTORY)
        .unwrap()
        .into_iter()
        .map(|one| (one.check, one.verdict, one.commits_back))
        .collect();
    assert_eq!(
        listed,
        [
            (String::from("lint"), None, 0),
            (String::from("tests"), Some(CheckVerdict::Pass), 2),
        ]
    );
}

#[test]
fn a_run_with_no_verdict_counts_by_its_tree_only_for_the_command_the_check_last_ran() {
    let mut runs = Runs::new();
    let base = CommitTree {
        commit: "base",
        tree: "older files",
    };
    let on_base = Ran {
        commit: "base",
        tree: "older files",
        ..SUITE
    };
    runs.ran_on(&on_base);
    runs.ran_on(&Ran {
        verdict: "no_verdict",
        ended_at: 20,
        ..SUITE
    });
    assert_eq!(
        runs.no_verdict_since(&[MERGE, base]),
        Some((String::from("head"), 0, 20))
    );
    runs.ran_on(&Ran {
        command: "two",
        ended_at: 30,
        ..on_base
    });
    assert_eq!(runs.no_verdict_since(&[MERGE, base]), None);
}

#[test]
fn the_runs_of_a_check_on_trees_are_its_own_whole_command_newest_first_with_why() {
    let mut runs = Runs::new();
    runs.ran_on(&SUITE);
    runs.ran_on(&Ran {
        command: "one target",
        ended_at: 15,
        ..SUITE
    });
    runs.ran_on(&Ran {
        key: Some("k1"),
        ended_at: 16,
        ..SUITE
    });
    runs.ended(
        &json!({ "name": "tests", "command": command("one"), "commit": "next" }),
        &json!({ "check": "tests", "tree": "later files", "verdict": "no_verdict", "why": "lost" }),
        20,
    );
    runs.ended(
        &json!({ "name": "tests", "command": command("one"), "commit": "next" }),
        &json!({ "check": "tests", "tree": "later files", "verdict": "fail", "why": "exit 1", "failures": ["a", "b"] }),
        30,
    );
    let listed: Vec<_> = Tracker::new(&mut runs.store)
        .runs_on_trees("tests", &command("one"))
        .unwrap()
        .into_iter()
        .map(|run| (run.tree, run.verdict, run.why, run.failures))
        .collect();
    let later = String::from("later files");
    assert_eq!(
        listed,
        [
            (
                later.clone(),
                Some(CheckVerdict::Fail),
                Some(String::from("exit 1")),
                vec![String::from("a"), String::from("b")]
            ),
            (later, None, Some(String::from("lost")), Vec::new()),
            (
                String::from("files"),
                Some(CheckVerdict::Pass),
                None,
                Vec::new()
            ),
        ]
    );
}

#[test]
fn the_runs_of_a_check_under_keys_leave_out_reused_steps_other_commands_and_runs_with_no_verdict() {
    let mut runs = Runs::new();
    runs.ran_on(&SUITE);
    let under_a_key = Ran {
        key: Some("k1"),
        verdict: "fail",
        ..SUITE
    };
    runs.ran_on(&under_a_key);
    for left_out in [
        Ran {
            command: "one target",
            ..under_a_key
        },
        Ran {
            verdict: "no_verdict",
            ..under_a_key
        },
    ] {
        runs.ran_on(&left_out);
    }
    runs.ended(
        &json!({ "name": "tests", "command": command("one"), "commit": "next", "reads": ["src/**"] }),
        &json!({ "check": "tests", "tree": "files", "verdict": "pass", "key": "k1", "reused_from": 1 }),
        20,
    );
    runs.ran_on(&Ran {
        key: Some("k2"),
        ended_at: 30,
        ..SUITE
    });
    let listed: Vec<_> = Tracker::new(&mut runs.store)
        .runs_under_keys("tests", &command("one"))
        .unwrap()
        .into_iter()
        .map(|run| (run.key, run.verdict, run.at.as_millisecond()))
        .collect();
    assert_eq!(
        listed,
        [
            (String::from("k2"), CheckVerdict::Pass, 30),
            (String::from("k1"), CheckVerdict::Fail, 10),
        ]
    );
}
