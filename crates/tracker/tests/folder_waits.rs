#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::Timestamp;
use jobs::{Job, Jobs, Request};
use os::{FolderHolder, HeldFolder, Observed};
use store::Store;
use test_services::Scripted;
use tracker::{Cursor, LONG_FOLDER_WAIT, NewsItem, NewsKind, Tier, news, news_up_to};
use uuid::Uuid;

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

fn runs(store: &mut Store, os: &Scripted, command: &str) -> Job {
    let request = Request {
        merge_check: false,
        sandbox: None,
        command: command.split(' ').map(String::from).collect(),
        dir: PathBuf::from("/work"),
        env: BTreeMap::new(),
        output_dir: PathBuf::from("/out"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: std::time::Duration::from_secs(10),
        time_limit: None,
        tag: None,
    };
    let job = Jobs::new(store, os)
        .launch(&request, "lane", at(0))
        .unwrap();
    os.set(
        &job.name,
        Observed::Running {
            pid: 1,
            memory_in_use: None,
        },
    );
    job
}

fn looks(store: &mut Store, os: &Scripted, job: &Job, holder: Option<&Job>, second: i64) {
    os.set_waits_for_folder(
        &job.name,
        Ok(holder.map(|holder| HeldFolder {
            folder: PathBuf::from("/work/target/debug"),
            holder: Some(FolderHolder {
                pid: 5,
                job: Some(holder.name.clone()),
            }),
        })),
    );
    Jobs::new(store, os).observe(job.id, at(second)).unwrap();
}

fn waits_told(items: Vec<NewsItem>) -> Vec<NewsItem> {
    items
        .into_iter()
        .filter(|item| item.kind == NewsKind::FolderWait)
        .collect()
}

#[test]
fn a_long_wait_for_a_build_folder_is_told_once_with_the_job_that_held_it_then() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    let os = Scripted::new();
    let builds = runs(&mut store, &os, "cargo build");
    let lints = runs(&mut store, &os, "cargo clippy");
    let tests = runs(&mut store, &os, "cargo test");
    let short = runs(&mut store, &os, "cargo doc");
    let long = LONG_FOLDER_WAIT.as_secs();
    looks(&mut store, &os, &tests, Some(&builds), 10);
    looks(&mut store, &os, &short, Some(&builds), 10);
    looks(&mut store, &os, &short, None, long);
    looks(&mut store, &os, &tests, Some(&lints), long + 60);

    let before = news(store.sql().unwrap(), Cursor::START, at(long), "").unwrap();
    assert_eq!(waits_told(before.items), []);
    let told = news(store.sql().unwrap(), before.cursor, at(long + 90), "").unwrap();
    let cursor = told.cursor;
    let told = waits_told(told.items);
    let [wait] = told.as_slice() else {
        panic!("one wait lasted: {told:?}");
    };
    assert_eq!((wait.job, wait.at), (Some(tests.id), at(10 + long)));
    assert_eq!(wait.kind.tier(), Tier::Summary, "a wait wakes nobody");
    assert_eq!(
        wait.says,
        format!(
            "job {} (`cargo test`) has waited 5m since {} for the build folder /work/target/debug, which job {} (`cargo build`) holds",
            tests.id,
            at(10),
            builds.id
        )
    );
    let later = news(store.sql().unwrap(), cursor, at(long + 900), "").unwrap();
    assert_eq!(waits_told(later.items), []);
    let as_of = news_up_to(&store, Cursor::START, at(long + 30), at(long + 900), "").unwrap();
    assert_eq!(waits_told(as_of.items), told);
}

#[test]
fn every_long_wait_of_a_job_that_has_worked_is_told_without_a_word_on_its_work() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    let os = Scripted::new();
    let builds = runs(&mut store, &os, "cargo build");
    let session = runs(&mut store, &os, "claude -p");
    let long = LONG_FOLDER_WAIT.as_secs();
    let (first, second) = (40 * 60, 80 * 60);
    Jobs::new(&mut store, &os)
        .observe(session.id, at(60))
        .unwrap();
    for began in [first, second] {
        looks(&mut store, &os, &session, Some(&builds), began);
        looks(&mut store, &os, &session, None, began + long + 60);
    }

    let told = news(store.sql().unwrap(), Cursor::START, at(second + 900), "").unwrap();
    let says: Vec<String> = waits_told(told.items)
        .into_iter()
        .map(|item| item.says)
        .collect();
    assert_eq!(
        says,
        [first, second].map(|began| format!(
            "job {} (`claude -p`) has waited 5m since {} for the build folder /work/target/debug, which job {} (`cargo build`) holds",
            session.id,
            at(began),
            builds.id
        ))
    );
}
