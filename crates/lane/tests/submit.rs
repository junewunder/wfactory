#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use lane::{Clock, Cx, Error, Said, Submitted};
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
