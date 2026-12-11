#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Clock, Error, Submitted};
use support::{Harness, captured};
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
