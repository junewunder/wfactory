#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use serde_json::json;
use store::Store;
use tracker::{
    Cursor, NewsItem, NewsKind, TOLD_AGAIN_AFTER, Tier, Tracker, UnitId, news, news_up_to,
};
use uuid::Uuid;

const GATE: [&str; 3] = ["cargo", "xtask", "check"];

fn at(after: SignedDuration) -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap() + after
}

fn hours(hours: i64) -> SignedDuration {
    SignedDuration::from_hours(hours)
}

struct Gates {
    _dir: tempfile::TempDir,
    store: Store,
    unit: UnitId,
}

impl Gates {
    fn new() -> Gates {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let unit = Tracker::new(&mut store)
            .add("gated", "", "unit", at(hours(0)))
            .unwrap();
        Gates {
            _dir: dir,
            store,
            unit,
        }
    }

    fn ran(&mut self, command: &[&str], ending: &serde_json::Value, ended: Timestamp) -> JobId {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO job (name, state, spec, launched_at, ended_at, ending)
             VALUES ((SELECT 'job-' || count(*) FROM job), 'exited', ?1, 0, ?2, ?3)",
            rusqlite::params![
                json!({ "command": command, "output": "/out" }).to_string(),
                ended.as_millisecond(),
                ending.to_string()
            ],
        )
        .unwrap();
        JobId(sql.last_insert_rowid())
    }

    fn passes_with(&mut self, tests: &[&str], when: SignedDuration) -> JobId {
        let job = self.ran(&GATE, &json!({ "how": "exited", "code": 0 }), at(when));
        assert!(self.keeps(job, tests, when));
        job
    }

    fn keeps(&mut self, job: JobId, tests: &[&str], when: SignedDuration) -> bool {
        let tests: BTreeSet<String> = tests.iter().copied().map(String::from).collect();
        let unit = self.unit;
        Tracker::new(&mut self.store)
            .keep_flaky_tests(job, Some(unit), &tests, at(when))
            .unwrap()
    }

    fn told(&self, after: Cursor, now: SignedDuration) -> (Vec<NewsItem>, Cursor) {
        let told = news(self.store.sql().unwrap(), after, at(now), "").unwrap();
        let flaky = told
            .items
            .into_iter()
            .filter(|item| item.kind == NewsKind::FlakyTest)
            .collect();
        (flaky, told.cursor)
    }

    fn told_up_to(&self, upto: SignedDuration, now: SignedDuration) -> Vec<NewsItem> {
        news_up_to(&self.store, Cursor::START, at(upto), at(now), "")
            .unwrap()
            .items
            .into_iter()
            .filter(|item| item.kind == NewsKind::FlakyTest)
            .collect()
    }
}

#[test]
fn a_name_is_told_once_a_day_and_every_time_it_came_up_is_counted() {
    let mut gates = Gates::new();
    let first = gates.passes_with(&["races", "leaks"], hours(1));
    let (told, cursor) = gates.told(Cursor::START, hours(2));
    let seen: Vec<_> = told
        .iter()
        .map(|item| (item.test.as_deref(), item.unit, item.job))
        .collect();
    let unit = Some(gates.unit);
    let first_told = told.clone();
    assert_eq!(
        seen,
        [
            (Some("leaks"), unit, Some(first)),
            (Some("races"), unit, Some(first))
        ]
    );
    assert_eq!(NewsKind::FlakyTest.tier(), Tier::Summary);

    gates.passes_with(&["races"], hours(20));
    let (told, cursor) = gates.told(cursor, hours(21));
    assert_eq!(told, [], "within a day of the first item");
    let last = gates.passes_with(&["races"], hours(1) + TOLD_AGAIN_AFTER);
    let (told, _) = gates.told(cursor, hours(30));
    assert_eq!(told.len(), 1, "a day after the item, not after the second");
    assert_eq!(told[0].job, Some(last));
    assert_eq!(gates.told(Cursor::START, hours(30)).0.len(), 3);
    assert_eq!(
        gates.told_up_to(hours(2), hours(30)),
        first_told,
        "a name that came up again later is in the news as of before then"
    );

    let listed: Vec<_> = Tracker::new(&mut gates.store)
        .flaky_tests()
        .unwrap()
        .into_iter()
        .map(|flaky| (flaky.test, flaky.times, flaky.last_at, flaky.last_job))
        .collect();
    assert_eq!(
        listed,
        [
            (String::from("races"), 3, at(hours(25)), last),
            (String::from("leaks"), 1, at(hours(1)), first)
        ]
    );
}

#[test]
fn only_a_passing_run_of_a_named_command_is_left_to_read_and_only_once() {
    let mut gates = Gates::new();
    let passed = json!({ "how": "exited", "code": 0 });
    let gate = gates.ran(&GATE, &passed, at(hours(1)));
    gates.ran(&["cargo", "test"], &passed, at(hours(1)));
    gates.ran(&GATE, &json!({ "how": "exited", "code": 1 }), at(hours(1)));
    gates.ran(&GATE, &json!({ "how": "out_of_memory" }), at(hours(1)));
    let left = |gates: &mut Gates| -> Vec<JobId> {
        Tracker::new(&mut gates.store)
            .passing_outputs_not_read(&[GATE.map(String::from).to_vec()])
            .unwrap()
            .into_iter()
            .map(|output| output.job)
            .collect()
    };
    assert_eq!(left(&mut gates), [gate]);
    assert!(gates.keeps(gate, &["races"], hours(2)));
    assert_eq!(left(&mut gates), []);
    assert!(
        !gates.keeps(gate, &["races", "other"], hours(3)),
        "a second reader of the same output adds nothing"
    );
    let listed = Tracker::new(&mut gates.store).flaky_tests().unwrap();
    assert_eq!((listed.len(), listed[0].times), (1, 1));
}
