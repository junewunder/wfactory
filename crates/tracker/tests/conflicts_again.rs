#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::Timestamp;
use serde_json::json;
use store::Store;
use tracker::{
    Cursor, NewsItem, NewsKind, PULL_REQUEST_SYNC_STEP, Tier, Tracker, UnitId, news, news_up_to,
};
use uuid::Uuid;

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Journal {
    _dir: tempfile::TempDir,
    store: Store,
    unit: UnitId,
}

struct Sync<'a> {
    attempt: u32,
    pull_request: u64,
    head: &'a str,
    merges_base: bool,
    conflicted: &'a [&'a str],
}

fn conflict<'a>(head: &'a str, conflicted: &'a [&'a str]) -> Sync<'a> {
    Sync {
        attempt: 1,
        pull_request: 7,
        head,
        merges_base: true,
        conflicted,
    }
}

impl Journal {
    fn new() -> Journal {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let unit = Tracker::new(&mut store)
            .add("change it", "", "unit", at(0))
            .unwrap();
        Journal {
            _dir: dir,
            store,
            unit,
        }
    }

    fn syncs(&self, sync: &Sync<'_>, second: i64) {
        let input = json!({
            "number": sync.pull_request, "head": sync.head, "merge_base_branch": sync.merges_base,
        });
        let mut result = json!({ "head": sync.head });
        if !sync.conflicted.is_empty() {
            result["conflicted"] = json!(sync.conflicted);
        }
        let sql = self.store.sql().unwrap();
        let time = at(second).as_millisecond();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES (?1, ?2, (SELECT count(*) FROM effect), ?3, ?4, ?5)",
            rusqlite::params![
                self.unit.0,
                sync.attempt,
                PULL_REQUEST_SYNC_STEP,
                input.to_string(),
                time
            ],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
            rusqlite::params![result.to_string(), time, sql.last_insert_rowid()],
        )
        .unwrap();
    }

    fn told(&self, after: Cursor, second: i64) -> (Vec<NewsItem>, Cursor) {
        let told = news(self.store.sql().unwrap(), after, at(second), "").unwrap();
        (only_conflicts(told.items), told.cursor)
    }
}

fn only_conflicts(items: Vec<NewsItem>) -> Vec<NewsItem> {
    items
        .into_iter()
        .filter(|item| item.kind == NewsKind::ConflictsAgain)
        .collect()
}

#[test]
fn the_second_conflict_of_a_pull_request_is_told_once_with_the_files_of_both() {
    let journal = Journal::new();
    journal.syncs(&conflict("one", &["src/a.rs", "src/b.rs"]), 10);
    let (told, cursor) = journal.told(Cursor::START, 20);
    assert_eq!(told, [], "one conflict means a second check, not a third");

    journal.syncs(&conflict("two", &["src/b.rs", "src/c.rs"]), 30);
    let (told, cursor) = journal.told(cursor, 40);
    let [item] = told.as_slice() else {
        panic!("{told:?}");
    };
    assert_eq!(item.kind.tier(), Tier::Summary);
    assert_eq!(
        (item.unit, item.pull_request, item.at),
        (Some(journal.unit), Some(7), at(30))
    );
    assert_eq!(item.files, Some(vec![String::from("src/b.rs")]));
    assert_eq!(
        item.says,
        "pull request #7 is finished but conflicts with its base branch for the second time, so it needs its third full check. The files in conflict both times: src/b.rs"
    );

    journal.syncs(&conflict("three", &["src/b.rs"]), 50);
    assert_eq!(journal.told(cursor, 60).0, []);
    assert_eq!(journal.told(Cursor::START, 60).0.len(), 1);
    let up_to = |second| {
        let told = news_up_to(&journal.store, Cursor::START, at(second), at(100), "").unwrap();
        only_conflicts(told.items).len()
    };
    assert_eq!((up_to(29), up_to(45)), (0, 1));
}

#[test]
fn conflicts_in_other_files_each_time_name_the_files_of_either_time() {
    let journal = Journal::new();
    journal.syncs(&conflict("one", &["src/b.rs"]), 10);
    journal.syncs(
        &Sync {
            attempt: 2,
            ..conflict("two", &["src/a.rs"])
        },
        20,
    );
    let (told, _) = journal.told(Cursor::START, 30);
    assert_eq!(told.len(), 1, "a later attempt repairs the same change");
    assert_eq!(
        told[0].files,
        Some(vec![String::from("src/a.rs"), String::from("src/b.rs")])
    );
    assert!(told[0].says.contains("No file was in conflict both times"));
}

#[test]
fn only_a_new_conflict_with_the_base_of_the_same_pull_request_counts() {
    let journal = Journal::new();
    journal.syncs(&conflict("one", &["src/a.rs"]), 10);
    for other in [
        conflict("one", &["src/a.rs"]),
        conflict("two", &[]),
        Sync {
            merges_base: false,
            ..conflict("three", &[])
        },
        Sync {
            pull_request: 8,
            ..conflict("four", &["src/a.rs"])
        },
    ] {
        journal.syncs(&other, 20);
    }
    assert_eq!(journal.told(Cursor::START, 30).0, []);
}

#[test]
fn a_long_list_of_files_is_cut_in_words_and_whole_in_the_item() {
    let journal = Journal::new();
    let files: Vec<String> = (10..22).map(|number| format!("src/{number}.rs")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    journal.syncs(&conflict("one", &files), 10);
    journal.syncs(&conflict("two", &files), 20);
    let (told, _) = journal.told(Cursor::START, 30);
    assert_eq!(told[0].files.as_ref().map(Vec::len), Some(12));
    assert!(told[0].says.ends_with("src/19.rs and 2 more"));
}
