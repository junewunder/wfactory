#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::Timestamp;
use jobs::JobId;
use store::Store;
use tracker::{Cursor, FailedCheck, FailedStacks, NewsKind, last_failed_stack, news};
use uuid::Uuid;

struct Lander {
    _dir: tempfile::TempDir,
    store: Store,
}

fn heads(on: &[(u64, &str)]) -> BTreeMap<u64, String> {
    on.iter()
        .map(|(number, head)| (*number, (*head).to_owned()))
        .collect()
}

fn now() -> Timestamp {
    Timestamp::UNIX_EPOCH
}

impl Lander {
    fn new() -> Lander {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        Lander { _dir: dir, store }
    }

    fn fails(&mut self, quick: bool, on: &[(u64, &str)], failures: &[&str]) -> bool {
        let failed = FailedCheck {
            check: String::from("suite"),
            quick,
            pull_requests: on.iter().map(|(number, _)| *number).collect(),
            failures: failures.iter().map(|name| (*name).to_owned()).collect(),
            job: JobId(1),
            output: PathBuf::from("/jobs/output"),
        };
        FailedStacks::new(&mut self.store)
            .failed(failed, heads(on), now())
            .unwrap()
    }

    fn passes(&mut self, quick: bool, on: &[(u64, &str)]) {
        FailedStacks::new(&mut self.store)
            .passed(quick, &heads(on), now())
            .unwrap();
    }

    fn only_these_wait(&mut self, on: &[(u64, &str)]) {
        FailedStacks::new(&mut self.store)
            .only_these_wait(&heads(on), now())
            .unwrap();
    }

    fn shows(&self) -> Option<Vec<u64>> {
        last_failed_stack(self.store.sql().unwrap())
            .unwrap()
            .map(|last| last.failed.pull_requests)
    }
}

#[test]
fn the_same_failure_is_told_again_once_the_changes_it_was_told_of_are_settled() {
    let mut lander = Lander::new();
    assert!(lander.fails(false, &[(1, "a"), (2, "b")], &["reads", "writes"]));
    assert!(!lander.fails(false, &[(2, "b")], &["writes"]));
    assert!(
        lander.fails(false, &[(7, "g")], &["writes"]),
        "other changes"
    );
    lander.only_these_wait(&[(1, "a"), (2, "pushed")]);
    assert_eq!(lander.shows(), Some(vec![1, 2]), "1 still waits");
    assert!(lander.fails(false, &[(2, "pushed")], &["writes"]));
    lander.passes(false, &[(1, "a"), (2, "pushed")]);
    assert_eq!(lander.shows(), None);
    assert!(lander.fails(false, &[(1, "a")], &["reads"]));
    let news = news(lander.store.sql().unwrap(), Cursor::START, now(), "limit").unwrap();
    let told: Vec<_> = news
        .items
        .into_iter()
        .map(|item| {
            assert_eq!(item.kind, NewsKind::StackCheckFailed);
            item.pull_requests.unwrap()
        })
        .collect();
    assert_eq!(told, [vec![1, 2], vec![7], vec![2], vec![1]]);
}

#[test]
fn a_quick_pass_settles_a_quick_failure_and_no_full_one() {
    let mut lander = Lander::new();
    lander.fails(true, &[(1, "a")], &["reads"]);
    lander.passes(true, &[(1, "a")]);
    assert_eq!(lander.shows(), None);
    lander.fails(false, &[(1, "a")], &["reads"]);
    lander.passes(true, &[(1, "a")]);
    assert_eq!(lander.shows(), Some(vec![1]));
}

#[test]
fn a_failure_with_many_tests_names_the_first_five() {
    let mut lander = Lander::new();
    lander.fails(
        true,
        &[(1, "a"), (2, "b")],
        &["a", "b", "c", "d", "e", "f", "g"],
    );
    let last = last_failed_stack(lander.store.sql().unwrap()).unwrap();
    assert_eq!(
        last.unwrap().says,
        "the stack lander's quick check (suite) of #1, #2 failed: a, b, c, d, e and 2 more. Its output is in /jobs/output (job 1)"
    );
}
