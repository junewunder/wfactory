#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use goals::{Demonstrated, Fact, Furthest, GatePasses, Goals, Landed, Listed, Listing, Progress};
use goals::{Places, Sources, Work};
use lane::REVIEW_STEP;
use store::Store;
use tracker::{GATE_BASE_STEP, NewUnit, Outside, PULL_REQUEST_LANDED_STEP};
use wf::{Holds, SignedDuration, Timestamp, Tracker, UnitId, Value, issue_key, json};

const GATE: &str = "gate";

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

struct Journal {
    dir: tempfile::TempDir,
    steps: i64,
}

impl Journal {
    fn new() -> Journal {
        Journal {
            dir: tempfile::tempdir().unwrap(),
            steps: 0,
        }
    }

    fn store(&self) -> Store {
        Store::open(&self.dir.path().join("state.db"), uuid::Uuid::nil()).unwrap()
    }

    fn unit(&self) -> UnitId {
        let mut store = self.store();
        let mut tracker = Tracker::new(&mut store);
        let key = issue_key("o/r", 1);
        let new = NewUnit {
            title: "Work",
            kind: "issue",
            ..NewUnit::default()
        };
        tracker.ensure(&key, &new, now()).unwrap();
        let candidate = Outside::new(&key, "Work", "issue");
        let claim = tracker
            .claim_outside("lane", SignedDuration::from_mins(5), now(), &[candidate])
            .unwrap()
            .unwrap();
        tracker
            .finish(claim.unit.id, claim.attempt, "done", now())
            .unwrap();
        claim.unit.id
    }

    fn step(&mut self, unit: UnitId, kind: &str, input: &Value, result: &Value) {
        self.steps += 1;
        let store = self.store();
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, ?2, ?3, ?4, 0)",
            rusqlite::params![unit.0, self.steps, kind, input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?2, ended_at = 0 WHERE id = ?1",
            rusqlite::params![sql.last_insert_rowid(), result.to_string()],
        )
        .unwrap();
    }

    fn checks(&mut self, unit: UnitId, name: &str, commit: Option<&str>, verdict: &str) {
        let input = json!({"name": name, "commit": commit});
        let result = json!({"check": name, "verdict": verdict});
        self.step(unit, "check", &input, &result);
    }

    fn lands(&mut self, unit: UnitId, commit: &str) {
        let input = json!({"commit": commit});
        self.step(unit, PULL_REQUEST_LANDED_STEP, &input, &json!(commit));
    }

    fn demonstrated(&self, unit: UnitId) -> Fact<Demonstrated, String> {
        GatePasses::read(self.dir.path(), GATE).demonstrated(unit)
    }

    fn progress(&self, active: &dyn Fn(&str) -> Holds) -> Progress {
        let listing = Listing {
            read_at: now(),
            repo: String::from("o/r"),
            limit: 100,
            issues: vec![Listed {
                number: 1,
                url: String::from("https://github.test/o/r/issues/1"),
                state: String::from("open"),
                title: None,
                reason: None,
                parent: None,
                created_at: Some(now()),
                closed_at: None,
            }],
        };
        let passes = GatePasses::read(self.dir.path(), GATE);
        let work = Work::read(self.dir.path()).unwrap();
        let sources = Sources {
            demonstrated: &|unit| passes.demonstrated(unit),
            landed: &|commit| {
                Fact::Known(Landed {
                    commit: commit.to_owned(),
                    branch: String::from("origin/main"),
                })
            },
            active,
        };
        let places = Places::of(self.dir.path(), None).unwrap();
        let mut goals = Goals::of(&listing, &work, &places).with_progress(&sources, &places);
        goals.goals[0].issues[0].progress.take().unwrap()
    }
}

fn passed<Why>(unit: UnitId, commit: &str) -> Fact<Demonstrated, Why> {
    Fact::Known(Demonstrated {
        commit: commit.to_owned(),
        check: String::from(GATE),
        unit,
    })
}

#[test]
fn only_a_pass_of_the_gate_on_the_units_own_commit_demonstrates_it() {
    let mut journal = Journal::new();
    let unit = journal.unit();
    journal.checks(unit, "lint", Some("a"), "pass");
    journal.checks(unit, GATE, Some("a"), "fail");
    let compared = json!({"check": GATE, "commit": "a"});
    journal.step(unit, GATE_BASE_STEP, &compared, &json!({"base": "base"}));
    journal.checks(unit, GATE, Some("base"), "pass");
    assert_eq!(journal.demonstrated(unit), Fact::None);

    journal.checks(unit, GATE, Some("b"), "pass");
    journal.checks(unit, GATE, Some("c"), "pass");
    journal.checks(unit, GATE, Some("d"), "fail");
    assert_eq!(journal.demonstrated(unit), passed(unit, "c"));
}

#[test]
fn a_pass_that_cannot_be_read_is_unknown_and_not_missing() {
    let mut journal = Journal::new();
    let unit = journal.unit();
    journal.checks(unit, GATE, None, "pass");
    let progress = journal.progress(&|_| Holds::Held);
    assert_eq!(progress.state, Furthest::Unknown);
    let Fact::Unknown { why } = progress.demonstrated else {
        panic!("{progress:?}");
    };
    assert!(why.as_str().contains("names no commit"), "{why}");

    journal.step(
        unit,
        REVIEW_STEP,
        &json!({"commit": null}),
        &json!({"found": "quoted transcript"}),
    );
    let Fact::Unknown { why } = journal.demonstrated(unit) else {
        panic!("a review of another shape was read");
    };
    assert!(
        why.contains("effect") && !why.contains("quoted transcript"),
        "{why}"
    );

    std::fs::write(journal.dir.path().join("state.db"), "no database").unwrap();
    let unread = journal.demonstrated(unit);
    assert!(matches!(unread, Fact::Unknown { .. }), "{unread:?}");
}

#[test]
fn an_issue_landed_twice_is_active_only_when_the_run_holds_the_later_landing() {
    let mut journal = Journal::new();
    let landed = [("a", "first"), ("b", "second")].map(|(checked, landed)| {
        let unit = journal.unit();
        journal.checks(unit, GATE, Some(checked), "pass");
        journal.lands(unit, landed);
        unit
    });
    let later = journal.unit();
    journal.checks(later, GATE, Some("c"), "pass");
    let progress = journal.progress(&|commit| match commit {
        "first" => Holds::Held,
        _ => Holds::NotHeld,
    });
    assert_eq!(progress.state, Furthest::Landed);
    assert_eq!(progress.demonstrated, passed(landed[1], "b"));
}
