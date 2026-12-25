use std::path::PathBuf;

use serde_json::{Value, json};
use store::Store;
use tracker::{Tracker, UnitId};

use super::{Db, NO_SCOPES, add, at, claim, requeue, status};
use crate::output::Render;

const UNIT: &str = "fix the parser";

struct Attempt<'a> {
    db: &'a Db,
    store: &'a mut Store,
    unit: UnitId,
    attempt: u32,
    steps: i64,
}

impl<'a> Attempt<'a> {
    fn begin(db: &'a Db, store: &'a mut Store) -> Attempt<'a> {
        let claimed = claim(store, 1);
        Attempt {
            db,
            store,
            unit: claimed.unit.id,
            attempt: claimed.attempt,
            steps: 0,
        }
    }

    fn step(&mut self, kind: &str, input: &Value, result: &Value) -> i64 {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            rusqlite::params![self.unit.0, self.attempt, self.steps, kind, input.to_string()],
        )
        .unwrap();
        let effect = sql.last_insert_rowid();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = 2 WHERE id = ?2",
            rusqlite::params![result.to_string(), effect],
        )
        .unwrap();
        self.steps += 1;
        effect
    }

    fn job(&mut self) -> (i64, PathBuf) {
        let name = format!("{}-{}-{}", self.unit, self.attempt, self.steps);
        let output = self.db.path.with_file_name(format!("{name}.out"));
        std::fs::write(&output, "line 3: no such rule\n").unwrap();
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO job (name, state, spec, launched_at) VALUES (?1, 'exited', ?2, 1)",
            rusqlite::params![name, json!({ "output": output }).to_string()],
        )
        .unwrap();
        (sql.last_insert_rowid(), output)
    }

    fn check_at(&mut self, name: &str, commit: &str, mut judged: Value) -> PathBuf {
        let (job, output) = self.job();
        judged["check"] = name.into();
        judged["job"] = job.into();
        self.step("check", &json!({ "name": name, "commit": commit }), &judged);
        output
    }

    fn check(&mut self, name: &str, judged: Value) -> PathBuf {
        self.check_at(name, "work", judged)
    }

    fn stuck(self) {
        Tracker::new(self.store)
            .escalate(self.unit, self.attempt, "3 rounds did not pass", at(3))
            .unwrap();
    }
}

fn fail() -> Value {
    json!({ "verdict": "fail", "exit": 1, "why": "exit 1" })
}

fn pass() -> Value {
    json!({ "verdict": "pass" })
}

fn under_the_stuck_unit(store: &mut Store) -> Vec<String> {
    let shown = status(
        store,
        &test_services::Scripted::new(),
        at(9),
        None,
        &NO_SCOPES,
        None,
    )
    .unwrap();
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(json["needs_the_owner"]["stuck"][0]["cause"], "unclassified");
    let text = shown.human();
    assert!(!text.contains("unclassified"), "{text}");
    text.lines()
        .skip_while(|line| !line.contains("is stuck since"))
        .skip(1)
        .take_while(|line| line.starts_with("    "))
        .map(|line| line.trim_start().to_owned())
        .collect()
}

#[test]
fn a_stuck_unit_names_the_check_that_failed_last_and_says_when_its_output_is_gone() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, UNIT, &[], 0);
    let mut attempt = Attempt::begin(&db, &mut store);
    attempt.check("lints", fail());
    let output = attempt.check("tests", fail());
    attempt.stuck();
    let line = format!("check tests: fail (exit 1), output {}", output.display());
    assert_eq!(under_the_stuck_unit(&mut store), [line.as_str()]);
    std::fs::remove_file(&output).unwrap();
    assert_eq!(
        under_the_stuck_unit(&mut store),
        [format!("{line} is gone")]
    );
}

#[test]
fn a_check_without_a_verdict_or_an_output_file_is_named_with_the_reason_on_one_line() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, UNIT, &[], 0);
    let mut attempt = Attempt::begin(&db, &mut store);
    let judged = json!({ "check": "tests", "verdict": "no_verdict", "why": "could not\nrun" });
    attempt.step("check", &json!({ "name": "tests" }), &judged);
    attempt.stuck();
    assert_eq!(
        under_the_stuck_unit(&mut store),
        ["check tests: no verdict (could not run), no output file"]
    );
}

#[test]
fn a_failure_of_an_earlier_attempt_is_not_named() {
    for last_attempt_checks in [true, false] {
        let db = Db::new();
        let mut store = db.store();
        let unit = add(&mut store, UNIT, &[], 0);
        let mut first = Attempt::begin(&db, &mut store);
        first.check("tests", fail());
        first.stuck();
        requeue(&mut store, unit, 4);
        let mut second = Attempt::begin(&db, &mut store);
        assert_eq!(second.attempt, 2);
        if last_attempt_checks {
            second.check("tests", pass());
        }
        second.stuck();
        let said = under_the_stuck_unit(&mut store);
        assert_eq!(said[0], "stuck 2 times in a row");
        assert!(!said.iter().any(|line| line.contains("check")), "{said:?}");
    }
}

#[test]
fn a_failure_the_same_check_passed_after_is_not_named_but_another_checks_is() {
    let db = Db::new();
    let mut store = db.store();
    add(&mut store, UNIT, &[], 0);
    let mut attempt = Attempt::begin(&db, &mut store);
    let lints = attempt.check("lints", fail());
    attempt.check("tests", fail());
    attempt.check("tests", pass());
    attempt.stuck();
    assert_eq!(
        under_the_stuck_unit(&mut store),
        [format!(
            "check lints: fail (exit 1), output {}",
            lints.display()
        )]
    );
}

#[test]
fn a_run_at_the_base_neither_is_the_units_failure_nor_clears_it() {
    for at_base in [pass(), fail()] {
        let db = Db::new();
        let mut store = db.store();
        add(&mut store, UNIT, &[], 0);
        let mut attempt = Attempt::begin(&db, &mut store);
        let ours = attempt.check("tests", fail());
        attempt.step(
            tracker::GATE_BASE_STEP,
            &json!({ "check": "tests", "commit": "work" }),
            &json!({ "base": "base" }),
        );
        attempt.check_at("tests", "base", at_base);
        let unit = attempt.unit;
        attempt.stuck();
        assert_eq!(
            under_the_stuck_unit(&mut store),
            [format!(
                "check tests: fail (exit 1), output {}",
                ours.display()
            )]
        );
        let steps = lane::last_attempt_steps(store.sql().unwrap(), unit).unwrap();
        let at_base: Vec<bool> = steps.iter().map(|step| step.at_base).collect();
        assert_eq!(at_base, [false, true]);
    }
}

#[test]
fn a_reused_pass_leads_to_the_output_of_the_run_it_reuses() {
    let db = Db::new();
    let mut store = db.store();
    let unit = add(&mut store, UNIT, &[], 0);
    let mut attempt = Attempt::begin(&db, &mut store);
    let (job, output) = attempt.job();
    let input = json!({ "name": "tests", "commit": "work" });
    let ran = attempt.step(
        "check",
        &input,
        &json!({ "check": "tests", "verdict": "pass", "reused_session_run": job }),
    );
    attempt.step(
        "check",
        &input,
        &json!({ "check": "tests", "verdict": "pass", "reused_from": ran }),
    );
    let line = format!(
        "check tests: pass, reused from an earlier run, output {}",
        output.display()
    );
    let steps = lane::last_attempt_steps(store.sql().unwrap(), unit).unwrap();
    let said: Vec<String> = steps.iter().map(ToString::to_string).collect();
    assert_eq!(said, [line.clone(), line]);
}
