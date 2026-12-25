#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use serde_json::json;
use store::Store;
use tracker::{Cursor, NewsItem, NewsKind, OVER_AS_LONG_AS_SEEN_WITHIN, Tracker, news};
use uuid::Uuid;

const FILE: &str = "a/tests/a.rs";

fn at(hours: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap() + SignedDuration::from_hours(hours)
}

struct Checks {
    _dir: tempfile::TempDir,
    store: Store,
}

impl Checks {
    fn new() -> Checks {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        Checks { _dir: dir, store }
    }

    fn ran(&self, command: &[&str], code: i32, hour: i64) -> JobId {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO job (name, state, spec, launched_at, ended_at, ending)
             VALUES ((SELECT 'job-' || count(*) FROM job), 'exited', ?1, 0, ?2, ?3)",
            rusqlite::params![
                json!({ "command": command, "output": "/out" }).to_string(),
                at(hour).as_millisecond(),
                json!({ "how": "exited", "code": code }).to_string()
            ],
        )
        .unwrap();
        JobId(sql.last_insert_rowid())
    }

    fn keeps(&mut self, job: JobId, file: &str, hour: i64) -> bool {
        let files = BTreeMap::from([(file.to_owned(), String::from("took 90.0s"))]);
        Tracker::new(&mut self.store)
            .keep_files_over_budget(job, &files, at(hour))
            .unwrap()
    }

    fn saw(&mut self, file: &str, hour: i64) -> JobId {
        let job = self.ran(&["cargo", "xtask", "check"], 0, hour);
        assert!(self.keeps(job, file, hour));
        job
    }

    fn told(&self) -> Vec<NewsItem> {
        news(self.store.sql().unwrap(), Cursor::START, at(1000), "")
            .unwrap()
            .items
            .into_iter()
            .filter(|item| item.kind == NewsKind::BranchOverBudget)
            .collect()
    }
}

#[test]
fn a_file_is_told_once_however_many_checks_see_it_and_again_only_after_a_day_without() {
    let mut checks = Checks::new();
    let first = checks.saw(FILE, 1);
    for hour in [2, 20, 40, 60] {
        checks.saw(FILE, hour);
    }
    let told = checks.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].job, Some(first));
    assert_eq!(told[0].files.as_deref(), Some(&[String::from(FILE)][..]));
    assert_eq!(told[0].unit, None, "it is a fault of the branch");
    assert!(told[0].says.contains(FILE) && told[0].says.contains("took 90.0s"));

    checks.saw("b/tests/b.rs", 61);
    assert_eq!(checks.told().len(), 2, "another file is another fault");
    checks.saw(FILE, 60 + OVER_AS_LONG_AS_SEEN_WITHIN.as_hours());
    assert_eq!(checks.told().len(), 3);
}

#[test]
fn a_recent_check_is_left_to_read_once_whether_it_passed_or_failed() {
    let mut checks = Checks::new();
    checks.ran(&["cargo", "xtask", "check"], 0, 1);
    let passed = checks.ran(&["cargo", "xtask", "check"], 0, 10);
    let failed = checks.ran(&["cargo", "xtask", "test", "-p", "a", "--lib"], 1, 11);
    checks.ran(&["cargo", "test"], 0, 12);
    let begins = [["cargo", "xtask", "check"], ["cargo", "xtask", "test"]]
        .map(|words| words.map(String::from).to_vec());
    let left = |checks: &mut Checks| -> Vec<JobId> {
        Tracker::new(&mut checks.store)
            .outputs_not_read_for_budgets(&begins, at(5))
            .unwrap()
            .into_iter()
            .map(|output| output.job)
            .collect()
    };
    assert_eq!(left(&mut checks), [passed, failed]);
    assert!(checks.keeps(passed, FILE, 13));
    assert!(!checks.keeps(passed, FILE, 14), "read a second time");
    assert_eq!(left(&mut checks), [failed]);
}
