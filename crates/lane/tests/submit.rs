#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use lane::{Ask, Clock, Cx, Error, Said, Submitted};
use os::Observed;
use support::{Harness, SessionPlan, captured, exited};
use tracker::UnitId;

fn open_step(harness: &Harness, attempt: u32, seq: i64, kind: &str) -> i64 {
    let conn = harness.sql();
    conn.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, ?1, ?2, ?3, '{}', 0)",
        rusqlite::params![attempt, seq, kind],
    )
    .unwrap();
    conn.last_insert_rowid()
}

fn submission(harness: &Harness, effect: i64) -> Option<(String, String)> {
    harness
        .sql()
        .query_row(
            "SELECT outcome, report FROM submission WHERE effect = ?1",
            [effect],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()
}

#[test]
fn a_submit_is_recorded_while_its_step_is_open_and_a_second_replaces_it() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let effect = open_step(&harness, claim.attempt, 1, "session");
    let mut store = harness.store();
    let now = harness.clock.now();
    let ((), capture) = captured(|| {
        lane::submit(
            &mut store,
            UnitId(1),
            1,
            effect,
            Submitted::Needs,
            "which one?",
            now,
        )
        .unwrap();
    });
    assert_eq!(
        submission(&harness, effect),
        Some((String::from("needs"), String::from("which one?")))
    );
    lane::submit(
        &mut store,
        UnitId(1),
        1,
        effect,
        Submitted::HandsBack,
        "later",
        now,
    )
    .unwrap();
    assert_eq!(
        submission(&harness, effect),
        Some((String::from("hands_back"), String::from("later")))
    );
    let logged = capture.named("session.submitted");
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0]["outcome"], "needs");
    assert_eq!(logged[0]["effect"], effect.to_string());
}

#[test]
fn a_submit_after_its_step_finished_or_its_claim_moved_on_records_nothing() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let finished = open_step(&harness, claim.attempt, 1, "session");
    harness
        .sql()
        .execute(
            "UPDATE effect SET result = '{}', ended_at = 0 WHERE id = ?1",
            [finished],
        )
        .unwrap();
    let not_a_session = open_step(&harness, claim.attempt, 2, "check");
    let open = open_step(&harness, claim.attempt, 3, "session");
    let mut store = harness.store();
    let now = harness.clock.now();
    for effect in [finished, not_a_session, 99] {
        let refused = lane::submit(&mut store, UnitId(1), 1, effect, Submitted::Done, "x", now);
        assert!(
            matches!(refused, Err(Error::MovedOn)),
            "{effect}: {refused:?}"
        );
    }
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.claim_next("thief");
    let refused = lane::submit(
        &mut store,
        UnitId(1),
        1,
        open,
        Submitted::Done,
        "x",
        harness.clock.now(),
    )
    .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "this session's unit has moved on: nothing was recorded"
    );
    for effect in [finished, not_a_session, open] {
        assert_eq!(submission(&harness, effect), None);
    }
}

fn session_submits_done_then(
    then: Vec<Observed>,
    on_stop: impl Fn(&Path) -> Option<String> + Send + Sync + 'static,
) -> (Said, Harness, Arc<Mutex<Vec<String>>>) {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        greeting: Some(String::from("hello, world")),
        submits: vec![(Submitted::Done, String::from("wrote it"))],
        then,
        ..SessionPlan::default()
    });
    let refusals = Arc::new(Mutex::new(Vec::new()));
    let kept = refusals.clone();
    let db = harness.db.clone();
    harness.os.on_stop(move |_| {
        kept.lock().unwrap().extend(on_stop(&db));
        Some(Observed::Absent)
    });
    let said = {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.poll = SignedDuration::from_secs(20);
        setup.settings.submit_grace = SignedDuration::from_secs(60);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let mut asked = support::ask("fix it");
        asked.time_limit = SignedDuration::from_mins(30);
        cx.session(&workspace, &asked).unwrap()
    };
    (said, harness, refusals)
}

fn session_effect(db: &Path) -> i64 {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row("SELECT id FROM effect WHERE kind = 'session'", [], |row| {
            row.get(0)
        })
        .unwrap()
}

fn submit_again(db: &Path) -> Result<Vec<tracker::Question>, Error> {
    let mut store = store::Store::open(db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
    lane::submit(
        &mut store,
        UnitId(1),
        1,
        session_effect(db),
        Submitted::HandsBack,
        "one more thing",
        support::start(),
    )
}

#[test]
fn a_second_submit_after_the_grace_stop_is_refused_naming_the_first() {
    let (said, harness, refusals) = session_submits_done_then(
        vec![Observed::Running {
            pid: 4,
            memory_in_use: None,
        }],
        |db| Some(submit_again(db).unwrap_err().to_string()),
    );
    assert!(matches!(said, Said::Done { .. }), "{said:?}");
    assert_eq!(
        *refusals.lock().unwrap(),
        [
            "this session already submitted done, and the lane stopped the session and its jobs when it kept running past the submit grace: a second submit is refused and nothing was recorded, so stop now"
        ]
    );
    assert_eq!(
        submission(&harness, session_effect(&harness.db)),
        Some((String::from("done"), String::from("wrote it")))
    );
}

#[test]
fn a_second_submit_after_the_step_took_the_first_as_its_result_is_refused_naming_it() {
    let (said, harness, _) = session_submits_done_then(vec![exited(0)], |_| None);
    assert!(matches!(said, Said::Done { .. }), "{said:?}");
    let refused = submit_again(&harness.db).unwrap_err();
    assert!(
        matches!(&refused, Error::SubmittedAlready { first, .. } if first == "done"),
        "{refused:?}"
    );
    assert!(
        refused.to_string().contains("took it as the step's result"),
        "{refused}"
    );
    let rewritten = harness.sql().execute(
        "UPDATE submission SET outcome = 'cant' WHERE effect = ?1",
        [session_effect(&harness.db)],
    );
    assert!(
        rewritten
            .unwrap_err()
            .to_string()
            .contains("the lane has acted on this submission"),
        "the store refuses it too"
    );
}

const TOOL: &str = "tell_owner";

fn open_step_asking(harness: &Harness, seq: i64, kind: &str, ask: &Ask) -> i64 {
    let effect = open_step(harness, 1, seq, kind);
    harness
        .sql()
        .execute(
            "UPDATE effect SET input = ?1 WHERE id = ?2",
            rusqlite::params![serde_json::to_string(ask).unwrap(), effect],
        )
        .unwrap();
    effect
}

fn asks_for(tools: &[&str]) -> Ask {
    Ask {
        asks_once_for: tools.iter().map(|tool| (*tool).to_owned()).collect(),
        ..support::ask("fix it")
    }
}

fn submits(harness: &Harness, effect: i64, outcome: Submitted) -> Result<(), String> {
    lane::submit(
        &mut harness.store(),
        UnitId(1),
        1,
        effect,
        outcome,
        "wrote it",
        harness.clock.now(),
    )
    .map(drop)
    .map_err(|error| error.to_string())
}

fn calls(harness: &Harness, effect: i64, tool: &str) {
    let mut store = harness.store();
    lane::session_scope(&store, &harness.state_dir, UnitId(1), 1, effect)
        .unwrap()
        .called(&mut store, tool, harness.clock.now())
        .unwrap();
}

fn moves(harness: &Harness) -> Vec<(String, String)> {
    harness
        .sql()
        .prepare(
            "SELECT json_extract(detail, '$.tool'), event FROM transition WHERE machine = 'wanted_call' ORDER BY id",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn moved(events: &[(&str, &str)]) -> Vec<(String, String)> {
    events
        .iter()
        .map(|(tool, event)| ((*tool).to_owned(), (*event).to_owned()))
        .collect()
}

fn after_held_done(plan: SessionPlan) -> (Said, Harness, support::Capture) {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let db = harness.db.clone();
    harness.sessions_know_their_unit(move |unit, spec| {
        let effect = session_effect(&db);
        let mut store = store::Store::open(&db, uuid::Uuid::from_u128(support::STORE_ID)).unwrap();
        std::fs::write(spec.dir.join(support::GREETING), "hello, world").unwrap();
        let held = lane::submit(
            &mut store,
            unit,
            1,
            effect,
            Submitted::Done,
            "wrote the greeting",
            support::start(),
        );
        assert!(
            matches!(held, Err(Error::AskedToCallFirst { .. })),
            "{held:?}"
        );
        plan.clone()
    });
    harness.os.on_stop(|_| Some(Observed::Absent));
    let (said, log) = captured(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.poll = SignedDuration::from_mins(1);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let mut ask = asks_for(&[TOOL]);
        ask.time_limit = SignedDuration::from_mins(5);
        cx.session(&workspace, &ask).unwrap()
    });
    (said, harness, log)
}

#[test]
fn a_session_that_exits_on_its_own_keeps_the_held_done_and_its_report() {
    let (said, harness, log) = after_held_done(SessionPlan::ends(vec![exited(0)]));
    assert!(
        matches!(&said, Said::Done { report, .. } if report == "wrote the greeting"),
        "{said:?}"
    );
    let effect = session_effect(&harness.db);
    assert_eq!(
        submission(&harness, effect),
        Some((String::from("done"), String::from("wrote the greeting")))
    );
    assert!(matches!(
        submit_again(&harness.db),
        Err(Error::SubmittedAlready { .. })
    ));
    let submitted = log.named("session.submitted");
    assert_eq!(submitted.len(), 1);
    assert_eq!(submitted[0]["took_held_done"], "true");
    assert!(
        log.named("transition")
            .iter()
            .filter(|event| event["machine"] == "wanted_call")
            .all(|event| !event["detail"].contains("wrote the greeting")),
        "keep the held report out of the transition log"
    );
}

#[test]
fn changing_the_same_file_after_a_held_done_leaves_the_session_silent() {
    let (said, harness, _) = after_held_done(SessionPlan {
        greeting: Some(String::from("hello, again")),
        ..SessionPlan::ends(vec![exited(0)])
    });
    assert_eq!(said, Said::Silent);
    assert_eq!(submission(&harness, session_effect(&harness.db)), None);
}

#[test]
fn a_session_stopped_at_its_time_limit_loses_the_held_done() {
    let (said, harness, _) = after_held_done(SessionPlan::ends(vec![Observed::Running {
        pid: 4,
        memory_in_use: None,
    }]));
    assert_eq!(
        said,
        Said::Lost {
            how: String::from("ran past its limit of 5m")
        }
    );
    assert_eq!(harness.os.stops().len(), 1);
    assert_eq!(submission(&harness, session_effect(&harness.db)), None);
}

#[test]
fn a_lost_session_does_not_get_its_held_done() {
    let (said, harness, _) = after_held_done(SessionPlan::ends(vec![
        Observed::Running {
            pid: 4,
            memory_in_use: None,
        },
        Observed::Absent,
    ]));
    assert!(matches!(said, Said::Lost { .. }), "{said:?}");
    assert_eq!(submission(&harness, session_effect(&harness.db)), None);
}

#[test]
fn an_explicit_submission_takes_precedence_over_a_held_done() {
    let (said, _, _) = after_held_done(SessionPlan::says(Submitted::HandsBack, "try again"));
    assert!(matches!(said, Said::HandsBack { .. }), "{said:?}");
}

#[test]
fn the_first_done_without_a_wanted_call_is_not_recorded_and_the_second_is_with_or_without_it() {
    for calls_it in [true, false] {
        let harness = Harness::new();
        harness.claim("fix the greeting");
        let effect = open_step_asking(&harness, 1, "session", &asks_for(&[TOOL]));
        let ((), log) = captured(|| {
            let asked = submits(&harness, effect, Submitted::Done).unwrap_err();
            assert!(
                asked.contains(TOOL)
                    && asked.contains("This submit does not count and the session goes on")
                    && asked.contains("submit done again"),
                "{asked}"
            );
            assert_eq!(submission(&harness, effect), None);
            if calls_it {
                calls(&harness, effect, TOOL);
            }
            submits(&harness, effect, Submitted::Done).unwrap();
        });
        assert_eq!(
            submission(&harness, effect),
            Some((String::from("done"), String::from("wrote it")))
        );
        submits(&harness, effect, Submitted::Done).unwrap();
        let then = if calls_it { "call" } else { "submit_again" };
        assert_eq!(moves(&harness), moved(&[(TOOL, "ask"), (TOOL, then)]));
        let logged: Vec<String> = log
            .named("transition")
            .into_iter()
            .filter(|event| event["machine"] == "wanted_call")
            .map(|event| event["event"].clone())
            .collect();
        assert_eq!(logged, ["ask", then]);
    }
}

#[test]
fn only_the_wanted_tools_not_called_yet_are_asked_for_and_all_at_once() {
    let harness = Harness::new();
    harness.claim("fix the greeting");
    let effect = open_step_asking(&harness, 1, "session", &asks_for(&["a", "b", "c"]));
    for tool in ["b", "b", "another"] {
        calls(&harness, effect, tool);
    }
    let asked = submits(&harness, effect, Submitted::Done).unwrap_err();
    assert!(asked.contains("has not called a and c,"), "{asked}");
    calls(&harness, effect, "a");
    submits(&harness, effect, Submitted::Done).unwrap();
    assert_eq!(
        moves(&harness),
        moved(&[
            ("b", "call"),
            ("a", "ask"),
            ("c", "ask"),
            ("a", "call"),
            ("c", "submit_again"),
        ])
    );
}

#[test]
fn any_other_ending_a_call_made_before_and_an_ask_that_names_no_tool_are_taken_at_once() {
    for outcome in [Submitted::Cant, Submitted::Needs, Submitted::HandsBack] {
        let harness = Harness::new();
        harness.claim("fix the greeting");
        let effect = open_step_asking(&harness, 1, "session", &asks_for(&[TOOL]));
        submits(&harness, effect, outcome).unwrap();
        assert_eq!(moves(&harness), []);
    }
    let harness = Harness::new();
    harness.claim("fix the greeting");
    let names_none = open_step_asking(&harness, 1, "session", &asks_for(&[]));
    submits(&harness, names_none, Submitted::Done).unwrap();
    assert_eq!(moves(&harness), []);
    let called = open_step_asking(&harness, 2, "session", &asks_for(&[TOOL]));
    calls(&harness, called, TOOL);
    submits(&harness, called, Submitted::Done).unwrap();
    assert_eq!(moves(&harness), moved(&[(TOOL, "call")]));
}

#[test]
fn a_session_that_goes_on_after_a_wait_is_not_asked_for_what_it_did_or_was_asked_before() {
    for calls_it in [true, false] {
        let harness = Harness::new();
        harness.claim("fix the greeting");
        let first = open_step_asking(&harness, 1, "session", &asks_for(&[TOOL]));
        if calls_it {
            calls(&harness, first, TOOL);
        } else {
            submits(&harness, first, Submitted::Done).unwrap_err();
        }
        let id = lane::fresh_session_id(harness.store().sessions_from(), first);
        let goes_on = Ask {
            continues: serde_json::from_value(serde_json::json!({ "id": id })).unwrap(),
            ..asks_for(&[TOOL])
        };
        let second = open_step_asking(&harness, 2, "session", &goes_on);
        harness
            .sql()
            .execute(
                "UPDATE effect SET session_start = ?1 WHERE id = ?2",
                rusqlite::params![
                    serde_json::to_string(&lane::SessionStart::Continues { id }).unwrap(),
                    second
                ],
            )
            .unwrap();
        submits(&harness, second, Submitted::Done).unwrap();
        let another = open_step_asking(&harness, 3, "session", &asks_for(&[TOOL]));
        submits(&harness, another, Submitted::Done).unwrap_err();
    }
}

#[test]
fn a_review_is_never_asked_for_a_call() {
    let harness = Harness::new();
    harness.claim("fix the greeting");
    let effect = open_step_asking(&harness, 1, "review", &asks_for(&[TOOL]));
    submits(&harness, effect, Submitted::Pass).unwrap();
    assert_eq!(moves(&harness), []);
}
