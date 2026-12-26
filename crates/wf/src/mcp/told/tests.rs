use std::io::Write;
use std::path::Path;

use jiff::SignedDuration;
use lane::{Clock, Handing, Prompted, Submitter, WF_EFFECT};
use machines::told_message::State;
use rusqlite::params;
use serde_json::{Value, json};
use store::Store;
use test_services::Scripted;
use tracker::{Acting, GivenIn, LONGEST_MESSAGE_BYTES, ToldMessage, ToldMessages, Tracker, UnitId};

use super::super::for_tests::{job, lane_session, owner_session, serving};
use super::super::{Served, Server};
use crate::SystemClock;
use crate::commands::open_store;

const TEXT: &str = "the fault is in the parser, leave the printer alone";
const HOLDER: &str = "a-session";

fn open(state: &Path) -> Store {
    open_store(state, SystemClock.now()).unwrap()
}

fn unit_with_a_session(state: &Path, holder: &str) -> (UnitId, i64) {
    let mut store = open(state);
    let now = SystemClock.now();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("mend it", "", "unit", now).unwrap();
    tracker
        .take_unit(id, holder, SignedDuration::from_hours(1), now)
        .unwrap()
        .unwrap();
    let sql = store.sql().unwrap();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         VALUES (?1, 1, 0, 'session', '{}', 0)",
        params![id.0],
    )
    .unwrap();
    (id, sql.last_insert_rowid())
}

fn session_of((unit, effect): (UnitId, i64)) -> Served {
    let mut session = lane_session(Submitter::Session, vec![job()]);
    if let Served::Lane(scope) = &mut session {
        scope.unit.id = unit;
        scope.effect = effect;
    }
    session
}

fn tell(state: &Path, unit: UnitId, text: &str) {
    ToldMessages::new(&mut open(state))
        .tell(unit, text, &Acting::default(), SystemClock.now())
        .unwrap();
}

fn told(state: &Path, unit: UnitId) -> Vec<ToldMessage> {
    tracker::told_messages(open(state).sql().unwrap(), unit).unwrap()
}

fn call_into(server: &mut Server<'_>, tool: &str, arguments: Value, output: impl Write + Send) {
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    });
    server
        .serve([Ok(request.to_string())].into_iter(), output)
        .unwrap();
}

fn texts(answer: &[u8]) -> Vec<String> {
    let answer: Value = serde_json::from_slice(answer).unwrap();
    answer["result"]["content"]
        .as_array()
        .unwrap_or_else(|| panic!("{answer}"))
        .iter()
        .map(|block| block["text"].as_str().unwrap().to_owned())
        .collect()
}

fn call(server: &mut Server<'_>, tool: &str, arguments: Value) -> Vec<String> {
    let mut answer = Vec::new();
    call_into(server, tool, arguments, &mut answer);
    texts(&answer)
}

fn past_answers(server: &mut Server<'_>) -> Vec<String> {
    call(server, "past_answers", json!({ "words": "parser" }))
}

fn passing_checks() -> Scripted {
    let os = Scripted::new();
    os.on_start(|_| {
        vec![os::Observed::Ended(os::End {
            how: os::How::Exited { code: 0 },
            ended_at: None,
            memory_peak: None,
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        })]
    });
    os
}

#[test]
fn a_check_run_after_the_message_answers_with_the_text_in_front_and_both_whole() {
    let state = tempfile::tempdir().unwrap();
    let os = passing_checks();
    let mut without = serving(
        session_of(unit_with_a_session(state.path(), "lane-1")),
        state.path(),
        &os,
    );
    let check = json!({ "check": "gate", "wait_seconds": 5 });
    let plain = call(&mut without, "run_check", check.clone());
    assert!(plain[0].contains("pass"), "{plain:?}");

    let session = unit_with_a_session(state.path(), "lane-2");
    let mut server = serving(session_of(session), state.path(), &os);
    let longest = "x".repeat(LONGEST_MESSAGE_BYTES);
    tell(state.path(), session.0, &longest);
    let said = call(&mut server, "run_check", check);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].starts_with("Message from the person who runs this factory"));
    assert!(said[0].ends_with(&format!("\n\n{longest}")));
    assert!(said[1].contains("pass"), "{}", said[1]);
    let first_words = |text: &str| {
        text.split_whitespace()
            .take(5)
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(first_words(&said[1]), first_words(&plain[0]));
    assert_eq!(past_answers(&mut server).len(), 1, "it is given once");
    let kept = told(state.path(), session.0);
    let given = kept[0].given.as_ref().unwrap();
    assert_eq!(given.given_in, GivenIn::AnswerOf(String::from("run_check")));
    assert_eq!((given.attempt, given.effect), (1, session.1));
}

struct CallsWhileSending<'a, 'os> {
    other: &'a mut Server<'os>,
    first: Vec<u8>,
    second: Option<Vec<String>>,
}

impl Write for CallsWhileSending<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.second.is_none() {
            self.second = Some(past_answers(self.other));
        }
        self.first.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_call_answered_while_another_answer_is_being_sent_does_not_get_the_text_again() {
    let state = tempfile::tempdir().unwrap();
    let os = Scripted::new();
    let session = unit_with_a_session(state.path(), "lane-1");
    let mut one = serving(session_of(session), state.path(), &os);
    let mut other = serving(session_of(session), state.path(), &os);
    tell(state.path(), session.0, TEXT);
    let mut sending = CallsWhileSending {
        other: &mut other,
        first: Vec::new(),
        second: None,
    };
    call_into(
        &mut one,
        "past_answers",
        json!({ "words": "parser" }),
        &mut sending,
    );
    assert_eq!(texts(&sending.first).len(), 2);
    assert_eq!(sending.second.unwrap().len(), 1);
}

#[test]
fn calls_at_the_same_moment_give_the_text_to_one_of_them() {
    let state = tempfile::tempdir().unwrap();
    let session = unit_with_a_session(state.path(), "lane-1");
    tell(state.path(), session.0, TEXT);
    let ready = std::sync::Barrier::new(4);
    let blocks: usize = std::thread::scope(|threads| {
        let calls: Vec<_> = (0..4)
            .map(|_| {
                threads.spawn(|| {
                    let os = Scripted::new();
                    let mut server = serving(session_of(session), state.path(), &os);
                    ready.wait();
                    past_answers(&mut server).len()
                })
            })
            .collect();
        calls.into_iter().map(|call| call.join().unwrap()).sum()
    });
    assert_eq!(blocks, 4 + 1);
}

#[test]
fn a_submit_that_crosses_the_message_is_accepted_and_leaves_it_waiting() {
    let state = tempfile::tempdir().unwrap();
    let os = Scripted::new();
    let session = unit_with_a_session(state.path(), "lane-1");
    let mut server = serving(session_of(session), state.path(), &os);
    tell(state.path(), session.0, TEXT);
    let done = json!({ "outcome": "done", "report": "mended" });
    let said = call(&mut server, "submit", done);
    assert_eq!(said.len(), 1, "{said:?}");
    let submitted: i64 = open(state.path())
        .sql()
        .unwrap()
        .query_row("SELECT count(*) FROM submission", [], |row| row.get(0))
        .unwrap();
    assert_eq!(submitted, 1, "{said:?}");
    assert_eq!(
        past_answers(&mut server).len(),
        1,
        "a session that submitted is over, so it takes nothing"
    );
    assert_eq!(told(state.path(), session.0)[0].state, State::Waiting);
}

#[test]
fn a_refused_submit_carries_the_text_since_the_session_goes_on() {
    let state = tempfile::tempdir().unwrap();
    let os = Scripted::new();
    let session = unit_with_a_session(state.path(), "lane-1");
    let mut server = serving(session_of(session), state.path(), &os);
    tell(state.path(), session.0, TEXT);
    let said = call(&mut server, "submit", json!({ "outcome": "done" }));
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].ends_with(TEXT), "{said:?}");
}

#[test]
fn a_message_reaches_no_other_units_session() {
    let state = tempfile::tempdir().unwrap();
    let os = Scripted::new();
    let mine = unit_with_a_session(state.path(), "lane-1");
    let theirs = unit_with_a_session(state.path(), "lane-2");
    tell(state.path(), mine.0, TEXT);
    let mut other = serving(session_of(theirs), state.path(), &os);
    assert_eq!(past_answers(&mut other).len(), 1);
    let mut mistaken = serving(session_of((mine.0, theirs.1)), state.path(), &os);
    assert_eq!(
        past_answers(&mut mistaken).len(),
        1,
        "{WF_EFFECT} is not its own"
    );
    let mut right = serving(session_of(mine), state.path(), &os);
    assert!(past_answers(&mut right)[0].ends_with(TEXT));
}

#[test]
fn an_owners_session_gets_what_is_told_to_the_unit_it_took() {
    let state = tempfile::tempdir().unwrap();
    let os = Scripted::new();
    let (unit, effect) = unit_with_a_session(state.path(), HOLDER);
    let mut session = owner_session(true);
    let Served::Lane(scope) = session_of((unit, effect)) else {
        panic!("a lane's session");
    };
    if let Served::Owner(owner) = &mut session
        && let Some(taking) = &mut owner.taking
    {
        taking.holder = Some(String::from(HOLDER));
        taking.handover.set(Handing::Prompt(Box::new(Prompted {
            unit: scope.unit.clone(),
            attempt: 1,
            effect,
            session: String::from("a session"),
            prompt: String::from("mend it"),
            ask: scope.ask.clone(),
            workspace: scope.workspace.clone(),
        })));
    }
    let mut server = serving(session, state.path(), &os);
    tell(state.path(), unit, TEXT);
    let said = past_answers(&mut server);
    assert!(said[0].ends_with(TEXT), "{said:?}");
    assert_eq!(past_answers(&mut server).len(), 1);
}
