#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use goals::{Listing, Measure, measures};
use lane::REVIEW_STEP;
use store::Store;
use tracker::GATE_BASE_STEP;
use wf::{Timestamp, Tracker, UnitId, Value, json};

const GATE: &str = "gate";

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Journal {
    dir: tempfile::TempDir,
}

struct Attempt<'j> {
    journal: &'j Journal,
    unit: UnitId,
    attempt: u32,
    steps: i64,
}

impl Journal {
    fn new() -> Journal {
        Journal {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn store(&self) -> Store {
        Store::open(&self.dir.path().join("state.db"), uuid::Uuid::nil()).unwrap()
    }

    fn unit(&self, title: &str) -> Attempt<'_> {
        let unit = Tracker::new(&mut self.store())
            .add(title, "", "issue", at(0))
            .unwrap();
        Attempt {
            journal: self,
            unit,
            attempt: 1,
            steps: 0,
        }
    }

    fn measure(&self, since: Option<Timestamp>) -> Measure {
        let listing = Listing {
            read_at: at(0),
            repo: String::from("o/r"),
            limit: 100,
            issues: Vec::new(),
        };
        measures(self.dir.path(), &listing, GATE, since)
            .unwrap()
            .measures
            .swap_remove(2)
    }

    fn counts(&self) -> (Option<(usize, usize)>, usize) {
        let measure = self.measure(None);
        let unknown = measure.unknown().iter().map(|it| it.count).sum();
        (measure.counted(), unknown)
    }
}

impl Attempt<'_> {
    fn step(&mut self, kind: &str, input: &Value, result: &Value, second: i64) -> &mut Self {
        self.steps += 1;
        let store = self.journal.store();
        let sql = store.sql().unwrap();
        let ended = at(second).as_millisecond();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![self.unit.0, self.attempt, self.steps, kind, input.to_string(), ended],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?2, ended_at = ?3 WHERE id = ?1",
            rusqlite::params![sql.last_insert_rowid(), result.to_string(), ended],
        )
        .unwrap();
        self
    }

    fn checks(&mut self, name: &str, commit: &str, verdict: &str) -> &mut Self {
        let input = json!({"name": name, "commit": commit});
        let result = json!({"check": name, "verdict": verdict});
        self.step("check", &input, &result, 0)
    }

    fn gate(&mut self, commit: &str, verdict: &str) -> &mut Self {
        self.checks(GATE, commit, verdict)
    }

    fn gate_base(&mut self, commit: &str, base: &str) -> &mut Self {
        let input = json!({"check": GATE, "commit": commit});
        self.step(GATE_BASE_STEP, &input, &json!({"base": base}), 0)
    }

    fn review(&mut self, commit: &str, reviewed: &str) -> &mut Self {
        let said = match reviewed {
            "pass" => "report",
            "fix" => "findings",
            _ => "why",
        };
        let result = json!({"reviewed": reviewed, said: "words"});
        self.step(REVIEW_STEP, &json!({"commit": commit}), &result, 0)
    }

    fn is_asked_what_else(&mut self, commit: &str) -> &mut Self {
        self.steps += 1;
        let input = json!({"commit": commit, "continues": {"id": "reviewer"}});
        self.journal
            .store()
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                rusqlite::params![self.unit.0, self.attempt, self.steps, REVIEW_STEP, input.to_string()],
            )
            .unwrap();
        self
    }
}

#[test]
fn a_pass_whose_review_gave_no_verdict_is_unknown_and_in_neither_count() {
    let journal = Journal::new();
    for (title, reviewed) in [
        ("One", "pass"),
        ("Two", "pass"),
        ("Three", "fix"),
        ("Four", "no_verdict"),
    ] {
        journal.unit(title).gate("a", "pass").review("a", reviewed);
    }
    assert_eq!(journal.counts(), (Some((1, 3)), 1));
    let human = journal.measure(None).human();
    for said in ["1 of 3 ", "Three (unit 3)", "1 unknown: the review"] {
        assert!(human.contains(said), "{said:?}: {human}");
    }
}

#[test]
fn a_pass_sent_back_stays_so_while_its_reviewer_is_asked_what_else() {
    let journal = Journal::new();
    journal
        .unit("One")
        .gate("a", "pass")
        .review("a", "fix")
        .is_asked_what_else("a");
    assert_eq!(journal.counts(), (Some((1, 1)), 0));
}

#[test]
fn a_unit_sent_back_once_and_then_passed_counts_one_of_its_two_gate_passes() {
    let journal = Journal::new();
    journal
        .unit("One")
        .gate("a", "pass")
        .review("a", "fix")
        .gate("b", "pass")
        .review("b", "pass");
    assert_eq!(journal.counts(), (Some((1, 2)), 0));
}

#[test]
fn only_passes_of_the_gate_count_and_one_never_reviewed_is_unknown() {
    let journal = Journal::new();
    journal
        .unit("Failed")
        .gate("a", "fail")
        .gate("b", "no_verdict");
    assert_eq!(journal.counts(), (None, 0));
    journal
        .unit("Gated again once pushed")
        .gate("a", "pass")
        .review("a", "pass")
        .checks("post status", "a", "pass")
        .gate("a", "pass");
    assert_eq!(journal.counts(), (Some((0, 1)), 1));
}

#[test]
fn a_review_judges_only_the_pass_of_its_own_commit_and_attempt() {
    let journal = Journal::new();
    let mut unit = journal.unit("One");
    unit.gate("a", "pass").review("b", "fix");
    unit.attempt = 2;
    unit.review("a", "fix");
    assert_eq!(journal.counts(), (None, 1));
}

#[test]
fn the_run_at_the_merge_base_is_no_pass_of_the_change() {
    let journal = Journal::new();
    journal
        .unit("Broke a test")
        .gate("a", "fail")
        .gate_base("a", "base")
        .gate("base", "pass")
        .gate("b", "pass")
        .review("b", "pass");
    assert_eq!(journal.counts(), (Some((0, 1)), 0));
}

#[test]
fn a_gate_that_failed_as_its_base_does_passed_once_a_review_follows() {
    let journal = Journal::new();
    journal
        .unit("On a red base")
        .gate("a", "fail")
        .gate_base("a", "base")
        .gate("base", "fail")
        .review("a", "fix");
    assert_eq!(journal.counts(), (Some((1, 1)), 0));
}

#[test]
fn the_three_most_recent_are_named_newest_first_and_since_leaves_older_passes_out() {
    let journal = Journal::new();
    for (second, title) in (0..).zip(["One", "Two", "Three", "Four"]) {
        let input = json!({"name": GATE, "commit": "a"});
        let passed = json!({"check": GATE, "verdict": "pass"});
        journal
            .unit(title)
            .step("check", &input, &passed, second)
            .review("a", "fix");
    }
    let measure = journal.measure(None);
    let named: Vec<_> = measure.recent().iter().map(|it| it.unit.0).collect();
    assert_eq!(named, [4, 3, 2]);
    assert_eq!(
        serde_json::to_value(&measure).unwrap()["recent"][0],
        json!({"title": "Four", "unit": 4})
    );
    assert_eq!(journal.measure(Some(at(3))).counted(), Some((1, 1)));
}
