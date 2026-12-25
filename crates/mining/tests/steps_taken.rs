#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lane::{StepTaken, WaitedFor, WhichAttempt, steps_taken};
use mining::{Part, unit_spent};
use serde_json::{Value, json};
use store::Store;
use tracker::{LaneWaits, On, RoomWait, Tracker, WaitInput, WaitsOn};
use wf::{SignedDuration, Timestamp, UnitId};

const LANE: &str = "lane-1";
const MINUTE_MS: i64 = 60_000;

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

struct Stored {
    _state: tempfile::TempDir,
    store: Store,
    unit: UnitId,
    attempt: u32,
    seq: u32,
}

impl Stored {
    fn claimed() -> Stored {
        let state = tempfile::tempdir().unwrap();
        let mut store =
            Store::open(&state.path().join(wf::DATABASE_FILE), uuid::Uuid::nil()).unwrap();
        let unit = Tracker::new(&mut store)
            .add("Greet the world", "", "issue", at(-30))
            .unwrap();
        let mut stored = Stored {
            _state: state,
            store,
            unit,
            attempt: 0,
            seq: 0,
        };
        stored.claim(0);
        stored
    }

    fn claim(&mut self, minute: i64) {
        Tracker::new(&mut self.store)
            .claim(LANE, SignedDuration::from_hours(9), at(minute))
            .unwrap()
            .unwrap();
        self.attempt += 1;
        self.seq = 0;
    }

    fn step(&mut self, kind: &str, input: &Value, from: i64, ended: Option<(i64, Value)>) {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![self.unit.0, self.attempt, self.seq, kind, input.to_string(), at(from).as_millisecond()],
        )
        .unwrap();
        self.seq += 1;
        if let Some((until, result)) = ended {
            sql.execute(
                "UPDATE effect SET result = ?2, ended_at = ?3 WHERE id = ?1",
                rusqlite::params![
                    sql.last_insert_rowid(),
                    result.to_string(),
                    at(until).as_millisecond()
                ],
            )
            .unwrap();
        }
    }

    fn check(&mut self, name: &str, from: i64, until: i64, result: Value) {
        self.step(
            "check",
            &json!({ "name": name, "commit": "c" }),
            from,
            Some((until, result)),
        );
    }

    fn waits_for_room(&mut self, from: i64, until: i64) {
        let wait = RoomWait {
            unit: self.unit,
            attempt: self.attempt,
            memory: Some(1),
            slots: Vec::new(),
            why: String::from("no room"),
        };
        let mut waits = LaneWaits::new(&mut self.store);
        waits.waits_for_room(LANE, &wait, || at(from)).unwrap();
        assert!(waits.end(LANE, WaitsOn::Room, || at(until)).unwrap());
    }

    fn pauses_for_usage(&mut self, from: i64, until: i64) {
        let mut waits = LaneWaits::new(&mut self.store);
        waits
            .paused_for_usage(LANE, at(until), "5% is left", || at(from))
            .unwrap();
        assert!(waits.end(LANE, WaitsOn::Usage, || at(until)).unwrap());
    }

    fn release(&mut self, minute: i64) {
        Tracker::new(&mut self.store)
            .release(self.unit, self.attempt, "again", at(minute))
            .unwrap();
    }

    fn taken(&self, which: WhichAttempt, now: i64) -> Vec<StepTaken> {
        steps_taken(self.store.sql().unwrap(), self.unit, which, None, at(now)).unwrap()
    }
}

fn minutes_waited(step: &StepTaken) -> Vec<(WaitedFor, i64)> {
    step.waited
        .iter()
        .map(|waited| (waited.waited_for, waited.ms / MINUTE_MS))
        .collect()
}

fn lines(steps: &[StepTaken]) -> Vec<String> {
    steps
        .iter()
        .map(|step| format!("{} | {}", step.name, step.ending()))
        .collect()
}

fn names(steps: &[StepTaken]) -> Vec<&str> {
    steps.iter().map(|step| step.name.as_str()).collect()
}

#[test]
fn a_check_that_waited_ten_minutes_and_ran_five_took_fifteen_and_waited_ten() {
    let mut stored = Stored::claimed();
    stored.check("full", 0, 15, json!({ "check": "full", "verdict": "pass" }));
    stored.waits_for_room(0, 10);
    let [step] = &stored.taken(WhichAttempt::Last, 20)[..] else {
        panic!("one row is one step");
    };
    assert_eq!((step.name.as_str(), step.step), ("check full", Some(0)));
    assert_eq!(step.ms, 15 * MINUTE_MS);
    assert_eq!(minutes_waited(step), [(WaitedFor::Room, 10)]);
    assert_eq!(step.ending(), "passed");
}

#[test]
fn the_waits_of_the_steps_add_up_to_what_spent_unit_says() {
    let mut stored = Stored::claimed();
    stored.pauses_for_usage(0, 9);
    stored.step(
        "session",
        &json!({}),
        2,
        Some((30, json!({ "said": "done" }))),
    );
    stored.waits_for_room(5, 14);
    stored.waits_for_room(28, 35);
    stored.check(
        "full",
        33,
        50,
        json!({ "check": "full", "verdict": "pass" }),
    );
    stored.waits_for_room(40, 42);
    let steps = stored.taken(WhichAttempt::Last, 60);
    let listed = |waited_for| -> i64 {
        steps
            .iter()
            .flat_map(|step| &step.waited)
            .filter(|waited| waited.waited_for == waited_for)
            .map(|waited| waited.ms)
            .sum()
    };
    let unit = Tracker::new(&mut stored.store).show(stored.unit).unwrap().0;
    let spent = unit_spent(stored.store.sql().unwrap(), &unit, None, at(60)).unwrap();
    assert_eq!(listed(WaitedFor::Room), spent.parts.of(Part::Room));
    assert_eq!(listed(WaitedFor::Usage), spent.parts.of(Part::Usage));
    assert_eq!(spent.parts.of(Part::Room), 18 * MINUTE_MS);
    assert_eq!(spent.parts.of(Part::Usage), 3 * MINUTE_MS);
    assert_eq!(names(&steps), ["session", "between steps", "check full"]);
    assert_eq!((steps[1].step, steps[1].ms), (None, 3 * MINUTE_MS));
}

#[test]
fn a_session_after_a_failed_check_or_a_review_that_sent_the_work_back_is_a_numbered_repair() {
    let mut stored = Stored::claimed();
    let done = |report: &str| json!({ "said": "done", "commit": "c", "report": report });
    let session = |stored: &mut Stored, minute, result| {
        stored.step(
            "session",
            &json!({ "prompt": "p" }),
            minute,
            Some((minute + 1, result)),
        );
    };
    session(&mut stored, 0, done("\nGreets.\nAnd more."));
    stored.check(
        "full",
        1,
        2,
        json!({ "check": "full", "verdict": "fail", "exit": 1, "why": "exit 1\nmore" }),
    );
    session(&mut stored, 2, json!({ "said": "lost", "how": "killed" }));
    session(&mut stored, 3, done("Fixed."));
    stored.step(
        "review",
        &json!({}),
        4,
        Some((
            5,
            json!({ "reviewed": "fix", "findings": "Say hello.\nTwice." }),
        )),
    );
    session(&mut stored, 5, done("Says hello."));
    stored.step(
        "review",
        &json!({}),
        6,
        Some((7, json!({ "reviewed": "pass", "report": "Good." }))),
    );
    session(&mut stored, 7, done("One more thing."));
    let steps = stored.taken(WhichAttempt::Last, 9);
    assert_eq!(
        lines(&steps),
        [
            "session | done: Greets.",
            "check full | failed: exit 1",
            "session, first repair | lost: killed",
            "session, first repair, continued | done: Fixed.",
            "review | sent back: Say hello.",
            "session, second repair | done: Says hello.",
            "review, second round | passed: Good.",
            "session, again | done: One more thing.",
        ]
    );
}

#[test]
fn a_review_that_continues_or_gave_no_verdict_is_no_further_round() {
    let mut stored = Stored::claimed();
    let asked = json!({ "prompt": "p", "commit": "c" });
    let continues = json!({ "prompt": "p", "commit": "c", "continues": "s" });
    let fix = json!({ "reviewed": "fix", "findings": "Say hello." });
    let more = json!({
        "reviewed": "fix",
        "findings": "Say hello.",
        "what_else": { "answer": "nothing_more" },
    });
    let lost = json!({ "reviewed": "no_verdict", "why": "no answer", "lost_tools": true });
    let none = json!({ "reviewed": "no_verdict", "why": "not at the candidate" });
    let done = json!({ "said": "done", "commit": "c", "report": "Fixed." });
    let ended = [
        ("review", &asked, lost),
        ("review", &continues, fix.clone()),
        ("review", &continues, more),
        ("session", &json!({}), done),
        ("review", &asked, none.clone()),
        ("review", &asked, none),
        ("review", &asked, fix),
    ];
    for (minute, (kind, input, result)) in (0..).zip(ended) {
        stored.step(kind, input, minute, Some((minute + 1, result)));
    }
    stored.step("review", &continues, 7, None);
    assert_eq!(
        lines(&stored.taken(WhichAttempt::Last, 9)),
        [
            "review | no verdict: no answer",
            "review, continued | sent back: Say hello.",
            "review, asked what else it found | sent back: Say hello.",
            "session, first repair | done: Fixed.",
            "review, second round | no verdict: not at the candidate",
            "review, second round, again | no verdict: not at the candidate",
            "review, second round, again | sent back: Say hello.",
            "review, asked what else it found | unfinished",
        ]
    );
}

#[test]
fn a_session_after_starting_over_is_a_new_try_with_repairs_and_rounds_of_its_own() {
    let mut stored = Stored::claimed();
    let done = json!({ "said": "done", "commit": "c", "report": "Greets." });
    let failed = json!({ "check": "full", "verdict": "fail", "why": "exit 1" });
    let ended = [
        ("session", done.clone()),
        (
            "review",
            json!({ "reviewed": "fix", "findings": "Say hello." }),
        ),
        ("session", done.clone()),
        (
            "review",
            json!({ "reviewed": "another_approach", "why": "Wrong design." }),
        ),
        ("start_over", json!({ "head": "d" })),
        ("session", done.clone()),
        ("check", failed),
        ("session", done),
        ("review", json!({ "reviewed": "pass", "report": "Good." })),
    ];
    for (minute, (kind, result)) in (0..).zip(ended) {
        stored.step(
            kind,
            &json!({ "name": "full" }),
            minute,
            Some((minute + 1, result)),
        );
    }
    assert_eq!(
        lines(&stored.taken(WhichAttempt::Last, 9)),
        [
            "session | done: Greets.",
            "review | sent back: Say hello.",
            "session, first repair | done: Greets.",
            "review, second round | another approach: Wrong design.",
            "start over for another approach | finished",
            "session, new try | done: Greets.",
            "check full | failed: exit 1",
            "session, first repair | done: Greets.",
            "review | passed: Good.",
        ]
    );
}

#[test]
fn an_unfinished_step_counts_until_its_attempt_ended_and_attempts_are_apart() {
    let mut stored = Stored::claimed();
    stored.step("session", &json!({}), 0, None);
    stored.release(10);
    stored.claim(40);
    stored.step("session", &json!({}), 40, None);
    let first = stored.taken(WhichAttempt::Number(1), 45);
    assert_eq!((first.len(), first[0].ms), (1, 10 * MINUTE_MS));
    assert_eq!(first[0].ending(), "unfinished");
    let last = stored.taken(WhichAttempt::Last, 45);
    assert_eq!((last[0].attempt, last[0].ms), (2, 5 * MINUTE_MS));
    let every = stored.taken(WhichAttempt::Every, 45);
    assert_eq!(every, [first, last].concat());
    assert_eq!(names(&every), ["session", "session"]);
}

#[test]
fn a_kind_this_build_does_not_know_goes_by_its_own_name_and_long_texts_are_cut() {
    let mut stored = Stored::claimed();
    let long = "a".repeat(5_000);
    stored.step(
        "polish_the_brass",
        &json!({ "with": [long] }),
        0,
        Some((1, json!({ "shine": 3 }))),
    );
    stored.step(
        "run",
        &json!({ "name": "lint" }),
        1,
        Some((
            2,
            json!({ "name": "lint", "how": { "ended": "exited", "code": 2 } }),
        )),
    );
    let steps = stored.taken(WhichAttempt::Last, 3);
    assert_eq!(names(&steps), ["polish_the_brass", "run lint"]);
    assert_eq!(steps[0].ending(), "finished");
    assert_eq!(steps[1].ending(), "failed: exit 2");
    assert!(steps[0].given["with"][0].as_str().unwrap().len() < 300);
}

#[test]
fn a_wait_step_names_what_it_waited_on_and_counts_whole_as_waiting() {
    let mut stored = Stored::claimed();
    let input = serde_json::to_value(WaitInput {
        on: vec![On::Unit(UnitId(3))],
        wake_on_stalled: false,
        give_up_after: None,
    })
    .unwrap();
    stored.step("wait", &input, 0, Some((8, json!({}))));
    let steps = stored.taken(WhichAttempt::Last, 9);
    assert_eq!(names(&steps), ["wait on unit 3"]);
    assert_eq!(minutes_waited(&steps[0]), [(WaitedFor::JobUnitOrTime, 8)]);
}
