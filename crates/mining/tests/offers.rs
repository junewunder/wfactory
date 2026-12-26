#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use jiff::SignedDuration;
use lane::{
    Ask, Gathered, MustRunTests, ReviewAsk, Reviewed, Reviewer, Run, RunCheck, Said, Transcript,
};
use mining::{LoggedSession, NamedCommand, Offer, Offered, StateLog};
use serde_json::{Value, json};
use store::Store;
use tracker::UnitId;
use wf::report::Step;

const MARKER: &str = "xylophone";
const UNIT: UnitId = UnitId(1);
const LIMIT: SignedDuration = SignedDuration::from_mins(5);

fn named(name: &str) -> NamedCommand {
    NamedCommand {
        name: name.to_owned(),
        command: vec![String::from("just"), name.to_owned()],
    }
}

fn gathered(name: &str) -> Gathered {
    serde_json::from_value(json!({"name": name, "bytes": 3})).unwrap()
}

fn ask(checks: &[&str], jobs: &[&str], inputs: &[&str]) -> Value {
    serde_json::to_value(Ask {
        prompt: format!("Fix the {MARKER}."),
        time_limit: LIMIT,
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: checks
            .iter()
            .map(|name| RunCheck {
                name: (*name).to_owned(),
                command: named(name).command,
                time_limit: LIMIT,
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                keyed: None,
                red_at_base: None,
                must_run_tests: MustRunTests::OnATarget,
            })
            .collect(),
        may_start: jobs
            .iter()
            .map(|name| Run {
                name: (*name).to_owned(),
                command: named(name).command,
                time_limit: LIMIT,
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
            })
            .collect(),
        may_prove: Vec::new(),
        read_first: inputs.iter().map(|name| gathered(name)).collect(),
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    })
    .unwrap()
}

fn review_ask(inputs: &[&str]) -> Value {
    let mut asked = serde_json::to_value(ReviewAsk {
        prompt: format!("Review the {MARKER}."),
        read_first: inputs.iter().map(|name| gathered(name)).collect(),
        time_limit: LIMIT,
        worker: None,
        asks_what_else: false,
        another_approach: None,
    })
    .unwrap();
    asked["commit"] = json!("abc");
    asked
}

fn offer(checks: &[&str], jobs: &[&str], inputs: &[&str]) -> Offer {
    Offer::Known(Offered {
        checks: checks.iter().map(|name| named(name)).collect(),
        jobs: jobs.iter().map(|name| named(name)).collect(),
        inputs: inputs.iter().map(|name| (*name).to_owned()).collect(),
    })
}

fn build(digit: char) -> String {
    digit.to_string().repeat(64)
}

struct Factory {
    dir: tempfile::TempDir,
    store: Store,
}

impl Factory {
    fn new() -> Factory {
        let dir = tempfile::tempdir().unwrap();
        wf::add_unit(dir.path(), "one", "", "fix").unwrap();
        let store = Store::open(
            &dir.path().join(wf::DATABASE_FILE),
            uuid::Uuid::from_u128(1),
        )
        .unwrap();
        let factory = Factory { dir, store };
        factory.logging(|| {});
        factory
    }

    fn logging(&self, log: impl FnOnce()) {
        let (layer, guard) = logdb::open(
            &wf::log_path(self.dir.path()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        test_log::captured_by(layer, log);
        drop(guard);
    }

    fn begins(&self, seq: i64, kind: &str, input: &str, build: Option<&str>) -> i64 {
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build) VALUES (1, 1, ?1, ?2, ?3, 0, ?4)",
            rusqlite::params![seq, kind, input, build],
        )
        .unwrap();
        sql.last_insert_rowid()
    }

    fn ends(&self, effect: i64, result: &Value) {
        self.store
            .sql()
            .unwrap()
            .execute(
                "UPDATE effect SET result = ?1, ended_at = 1 WHERE id = ?2",
                rusqlite::params![result.to_string(), effect],
            )
            .unwrap();
    }

    fn logs_session(&self, effect: i64, job: i64) {
        self.logging(|| {
            lane::log_session_ended(&lane::SessionEnded {
                unit: UNIT,
                attempt: 1,
                effect,
                job: jobs::JobId(job),
                workspace: Path::new("/w"),
                submit_command: &[],
                said: &Said::Silent,
                transcript: &Transcript::default(),
            });
        });
    }

    fn logs_owners_session(&self, effect: i64) {
        self.logging(|| {
            tracing::info!(
                name: "session.ended",
                unit = UNIT.0,
                attempt = 1,
                effect,
                said = "done",
                thread = "thread-1",
                "session.ended"
            );
        });
    }

    fn logs_review(&self, effect: i64, job: Option<i64>) {
        let transcript = Transcript::default();
        self.logging(|| {
            lane::log_review_ended(&lane::ReviewEnded {
                unit: UNIT,
                attempt: 1,
                effect,
                reviewed: &Reviewed::NoVerdict {
                    why: String::from("fixture"),
                },
                session: None,
                diffed_from: None,
                what_else: None,
                reviewer: job.map(|job| Reviewer {
                    job: jobs::JobId(job),
                    workspace: Path::new("/w"),
                    submit_command: &[],
                    transcript: &transcript,
                }),
            });
        });
    }

    fn sessions(&self) -> Vec<LoggedSession> {
        StateLog::open(self.dir.path())
            .unwrap()
            .logged_sessions(None)
            .unwrap()
    }

    fn offers(&self) -> Vec<Offer> {
        self.sessions().into_iter().map(|s| s.offer).collect()
    }
}

#[test]
fn each_session_of_an_attempt_gets_the_offer_and_build_of_its_own_step() {
    let factory = Factory::new();
    let first = factory.begins(
        0,
        "session",
        &ask(&["gate"], &["sweep"], &["issue.json"]).to_string(),
        Some(&build('a')),
    );
    let second = factory.begins(
        1,
        "session",
        &ask(&["gate"], &["bench"], &[]).to_string(),
        Some(&build('b')),
    );
    factory.ends(first, &json!({"said": "silent", "job": 70}));
    factory.ends(second, &json!({"said": "silent", "job": 71}));
    factory.logs_session(first, 70);
    factory.logs_session(second, 71);
    let found: Vec<_> = factory
        .sessions()
        .into_iter()
        .map(|s| (s.key.job(), s.step, s.build, s.offer))
        .collect();
    assert_eq!(
        found,
        [
            (
                Some(70),
                Step::Session,
                Some(build('a')),
                offer(&["gate"], &["sweep"], &["issue.json"])
            ),
            (
                Some(71),
                Step::Session,
                Some(build('b')),
                offer(&["gate"], &["bench"], &[])
            ),
        ],
        "Match a session to the step whose result names its job, not to the attempt's latest"
    );
}

#[test]
fn an_owners_session_logged_with_a_thread_and_no_job_is_matched_by_its_effect() {
    let factory = Factory::new();
    for (seq, job) in [(0, "sweep"), (1, "bench")] {
        let effect = factory.begins(seq, "session", &ask(&[], &[job], &[]).to_string(), None);
        factory.ends(effect, &json!({"said": "silent", "thread": "thread-1"}));
        factory.logs_owners_session(effect);
    }
    assert_eq!(
        factory.offers(),
        [offer(&[], &["sweep"], &[]), offer(&[], &["bench"], &[])]
    );
}

#[test]
fn a_session_without_its_step_row_is_unknown_and_one_offered_nothing_is_not() {
    let factory = Factory::new();
    let nothing = factory.begins(0, "session", &ask(&[], &[], &[]).to_string(), None);
    factory.ends(nothing, &json!({"said": "silent", "job": 70}));
    factory.logs_session(nothing, 70);
    factory.logs_session(900, 71);
    factory.logs_owners_session(901);
    let offers = factory.offers();
    assert_eq!(
        offers,
        [offer(&[], &[], &[]), Offer::Unknown, Offer::Unknown]
    );
    assert_ne!(
        serde_json::to_value(&offers[0]).unwrap(),
        serde_json::to_value(&offers[1]).unwrap()
    );
}

#[test]
fn a_step_that_ran_another_job_or_another_kind_does_not_lend_its_offer() {
    let factory = Factory::new();
    let effect = factory.begins(0, "session", &ask(&["gate"], &[], &[]).to_string(), None);
    factory.ends(effect, &json!({"said": "silent", "job": 70}));
    factory.logs_session(effect, 71);
    factory.logs_review(effect, Some(70));
    assert_eq!(factory.offers(), [Offer::Unknown, Offer::Unknown]);
}

#[test]
fn a_session_logged_before_its_step_ended_is_matched_by_its_effect() {
    let factory = Factory::new();
    let effect = factory.begins(0, "session", &ask(&["gate"], &[], &[]).to_string(), None);
    factory.logs_session(effect, 70);
    assert_eq!(factory.offers(), [offer(&["gate"], &[], &[])]);
}

#[test]
fn a_session_logged_twice_is_one_session() {
    let factory = Factory::new();
    let effect = factory.begins(0, "session", &ask(&["gate"], &[], &[]).to_string(), None);
    factory.logs_session(effect, 70);
    factory.logs_session(effect, 70);
    factory.logs_owners_session(effect);
    factory.logs_owners_session(effect);
    assert_eq!(factory.sessions().len(), 2);
}

#[test]
fn a_review_is_told_from_a_session_and_one_whose_reviewer_never_ran_is_left_out() {
    let factory = Factory::new();
    let ran = factory.begins(0, "review", &review_ask(&["issue.json"]).to_string(), None);
    factory.ends(ran, &json!({"reviewed": "pass", "job": 70}));
    factory.logs_review(ran, Some(70));
    let never = factory.begins(1, "review", &review_ask(&[]).to_string(), None);
    factory.ends(never, &json!({"reviewed": "no_verdict"}));
    factory.logs_review(never, None);
    let found: Vec<_> = factory
        .sessions()
        .into_iter()
        .map(|s| (s.step, s.offer))
        .collect();
    assert_eq!(found, [(Step::Review, offer(&[], &[], &["issue.json"]))]);
}

#[test]
fn a_step_whose_input_cannot_be_read_is_unknown_and_keeps_its_build() {
    let factory = Factory::new();
    for (seq, input) in [(0, "not json"), (1, "{}"), (2, r#"{"may_run": 4}"#)] {
        let effect = factory.begins(seq, "session", input, Some(&build('a')));
        factory.logs_session(effect, 70 + seq);
    }
    let found: Vec<_> = factory
        .sessions()
        .into_iter()
        .map(|s| (s.build, s.offer))
        .collect();
    assert_eq!(found, vec![(Some(build('a')), Offer::Unknown); 3]);
}

#[test]
fn a_logged_session_is_written_with_its_unit_attempt_and_job_beside_its_offer() {
    let factory = Factory::new();
    let effect = factory.begins(0, "session", &ask(&[], &[], &[]).to_string(), None);
    factory.logs_session(effect, 70);
    let written = serde_json::to_value(&factory.sessions()[0]).unwrap();
    assert_eq!(
        (&written["unit"], &written["attempt"], &written["job"]),
        (&json!(1), &json!(1), &json!(70)),
        "Keep SessionKey untagged, so its fields are flattened into the session: {written}"
    );
}

#[test]
fn what_is_returned_never_holds_the_prompt() {
    let factory = Factory::new();
    let session = ask(&["gate"], &["sweep"], &["issue.json"]).to_string();
    let review = review_ask(&["issue.json"]).to_string();
    assert!(session.contains(MARKER) && review.contains(MARKER));
    let effect = factory.begins(0, "session", &session, None);
    factory.logs_session(effect, 70);
    let effect = factory.begins(1, "review", &review, None);
    factory.logs_review(effect, Some(71));
    let sessions = factory.sessions();
    assert_eq!(sessions.len(), 2);
    let written = serde_json::to_string(&sessions).unwrap();
    assert!(written.contains("sweep") && written.contains("issue.json"));
    assert!(!written.contains(MARKER), "{written}");
    assert!(!format!("{sessions:?}").contains(MARKER));
}

fn tools_offered(effect: i64, kind: &str, tools: &[&str]) {
    tracing::info!(
        name: "tools.offered", unit = UNIT.0, attempt = 1, effect, kind,
        tools = %json!(tools), "tools.offered"
    );
}

#[test]
fn the_same_tool_has_separate_offers_and_calls_for_sessions_and_reviews() {
    let factory = Factory::new();
    let worker = factory.begins(0, "session", &ask(&[], &[], &[]).to_string(), None);
    let review = factory.begins(1, "review", &review_ask(&[]).to_string(), None);
    factory.logging(|| {
        tools_offered(worker, "session", &["submit"]);
        tools_offered(review, "review", &["submit"]);
        tools_offered(review, "session", &["wrong_step"]);
        tracing::info!(
            name: "tools.offered", owner_session = "outside", kind = "session",
            tools = %json!(["outside_tool"]), "tools.offered"
        );
    });
    factory.logs_session(worker, 70);
    factory.logs_session(worker, 70);
    factory.logging(|| {
        tracing::info!(
            name: "review.ended", unit = UNIT.0, attempt = 1, effect = review,
            job = 71, tool_calls = 1, "review.ended"
        );
        tracing::debug!(
            name: "review.tool", unit = UNIT.0, attempt = 1, job = 71,
            n = 0, tool = lane::served_name("submit"), input = "{}", "review.tool"
        );
    });
    let log = StateLog::open(factory.dir.path()).unwrap();
    let report = log.offered(None, 1).unwrap();
    assert_eq!(report.coverage.sessions_examined, 2);
    let uses: Vec<_> = report
        .offered
        .iter()
        .map(|row| {
            (
                row.step,
                row.name.as_str(),
                row.sessions_offered,
                row.sessions_called,
            )
        })
        .collect();
    assert_eq!(
        uses,
        [
            (Step::Session, "submit", 1, 0),
            (Step::Review, "submit", 1, 1)
        ]
    );
    assert_eq!(report.never_called, [report.offered[0].clone()]);
    let since = report.offered[1].last_session.as_microsecond();
    let recent = log.offered(Some(since), 1).unwrap();
    assert_eq!(
        recent.offered,
        [report.offered[1].clone()],
        "read the offer even when it was logged before the period"
    );
}

#[test]
fn unknown_offers_older_sessions_and_gaps_in_the_log_cannot_suggest_a_name_went_unused() {
    let factory = Factory::new();
    let input = ask(&["gate"], &["build"], &[]).to_string();
    let old = factory.begins(0, "session", &input, None);
    factory.logs_session(old, 70);
    let gap = factory.begins(1, "session", &input, None);
    let partial = factory.begins(2, "session", &input, None);
    let recent = factory.begins(3, "session", &input, None);
    factory.logging(|| {
        for effect in [900, partial, recent] {
            tools_offered(effect, "session", &["start_job", "run_check"]);
        }
        tracing::info!(
            name: "session.ended", unit = UNIT.0, attempt = 1, effect = partial,
            job = 73, tool_calls = 1, "session.ended"
        );
    });
    factory.logs_session(900, 71);
    factory.logs_session(gap, 72);
    factory.logs_session(recent, 74);
    let log = StateLog::open(factory.dir.path()).unwrap();
    let report = log.offered(None, 2).unwrap();
    assert_eq!(report.coverage.sessions_examined, 5);
    assert_eq!(report.coverage.sessions_judged, 1);
    assert_eq!(report.offered.len(), 4);
    assert!(report.offered.iter().all(|row| row.sessions_offered == 1));
    assert!(report.never_called.is_empty());
    let human = report.human();
    for reason in [
        "what it was offered is unknown",
        "tools.offered not yet written when the session ran",
        "no readable tools.offered for this session",
        "calls missing",
    ] {
        assert!(human.contains(&format!("{reason}: 1")), "{human}");
    }
}
