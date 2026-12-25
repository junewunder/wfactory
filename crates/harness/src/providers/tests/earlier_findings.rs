use tracker::Tracker;
use wf::Outcome;

use super::support::{self, Reading, Readings, SessionPlan};
use super::{ASKED_WHAT_ELSE, Factory, passes, stops};
use crate::earlier_findings::GATHERED;
use crate::issue_work::rounds::REVIEW_ROUNDS;
use lane::{Clock, Submitted};

const RINGS_TWICE: &str = "crates/bell/src/ring.rs:3 rings twice when the door is open.";
const NEVER_LIT: &str =
    "1. crates/lamp/src/lamp.rs is never lit.\n2. ring.rs:9 rings twice at noon.";
const STILL_TWICE: &str = "In `ring.rs` the bell rings twice at night.\n\nAnd lamp.rs flickers.";

fn asks_for(findings: &str) -> SessionPlan {
    SessionPlan::says(Submitted::Fix, findings)
}

fn writes(greeting: &str) -> SessionPlan {
    SessionPlan {
        writes: ["crates/bell/src/ring.rs", "crates/lamp/src/lamp.rs"]
            .map(|file| (file.to_owned(), format!("// {greeting}\n")))
            .to_vec(),
        ..SessionPlan::done(greeting)
    }
}

fn reading(factory: &Factory, readings: &Readings, plans: Vec<SessionPlan>) {
    for plan in plans {
        factory.session(SessionPlan {
            reads_what_its_prompt_names: Some(readings.clone()),
            ..plan
        });
    }
}

fn given(readings: &Readings) -> Vec<Reading> {
    let read = readings.lock().unwrap();
    read.iter()
        .filter(|one| one.path.ends_with(GATHERED))
        .cloned()
        .collect()
}

fn reviewed_commits(factory: &Factory) -> Vec<String> {
    let sql = factory.harness.sql();
    let mut query = sql
        .prepare(
            "SELECT json_extract(input, '$.commit') FROM effect
             WHERE kind = 'review' AND json_extract(input, '$.continues') IS NULL
             ORDER BY attempt, seq",
        )
        .unwrap();
    let commits = query.query_map([], |row| row.get(0)).unwrap();
    commits.collect::<Result<_, _>>().unwrap()
}

fn names_the_file(factory: &Factory) -> Vec<bool> {
    support::starts_of(&factory.harness, "claude")
        .iter()
        .map(|spec| support::prompt_of(spec).contains(GATHERED))
        .collect()
}

#[test]
fn review_findings_left_over_when_the_rounds_ran_out_are_the_units_cause_in_the_store() {
    let factory = Factory::new(&[], None);
    for greeting in ["one", "two", "three", "four"] {
        factory
            .session(writes(greeting))
            .session(asks_for(NEVER_LIT));
    }
    let settled = factory.work();
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains(NEVER_LIT), "{why}");
    let stuck = tracker::stuck_units(factory.harness.store().sql().unwrap()).unwrap();
    assert_eq!(stuck[0].cause.to_string(), REVIEW_ROUNDS);
}

#[test]
fn from_the_second_fix_on_sessions_and_reviewers_get_every_finding_also_after_a_requeue() {
    let factory = Factory::new(&[], None);
    let readings = Readings::default();
    reading(
        &factory,
        &readings,
        vec![
            writes("one"),
            asks_for(RINGS_TWICE),
            writes("two"),
            asks_for(NEVER_LIT),
            writes("three"),
            asks_for(STILL_TWICE),
            stops(),
        ],
    );
    let settled = factory.work();
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Cant { .. })),
        "{settled:?}"
    );
    let commits = reviewed_commits(&factory);
    let [first, second, third] = &commits[..] else {
        panic!("three reviews: {commits:?}");
    };
    let rounds = format!(
        "## Round 1, attempt 1, commit {first}\n\n{RINGS_TWICE}\n\n## Round 2, attempt 1, commit {second}\n\n{NEVER_LIT}\n"
    );
    let shared = "\n- `crates/bell/src/ring.rs`: 2 reviews, in rounds 1, 2\n\n## Round 1,";
    let read = given(&readings);
    assert_eq!(
        read.len(),
        3,
        "the third session, its reviewer and the session of the last fixes: {read:?}"
    );
    for one in &read[..2] {
        assert!(one.content.ends_with(&rounds), "{}", one.content);
        assert!(one.content.contains(shared), "{}", one.content);
    }
    let asked = 2 * (2 + ASKED_WHAT_ELSE);
    let named = names_the_file(&factory);
    assert!(
        named[..asked].iter().all(|names| !names) && named[asked] && named[asked + 1],
        "nothing before the third session names it: {named:?}"
    );

    Tracker::new(&mut factory.harness.store())
        .requeue(settled[0].unit, "try again", factory.harness.clock.now())
        .unwrap();
    readings.lock().unwrap().clear();
    reading(&factory, &readings, vec![stops()]);
    factory.work();
    let read = given(&readings);
    let [one] = &read[..] else {
        panic!("the first session of the new attempt reads it: {read:?}");
    };
    assert_eq!(one.attempt, 2);
    let rounds = format!(
        "\n- `crates/bell/src/ring.rs`: 3 reviews, in rounds 1, 2, 3\n- `crates/lamp/src/lamp.rs`: 2 reviews, in rounds 2, 3\n\n{}\n## Round 3, attempt 1, commit {third}\n\n{STILL_TWICE}\n",
        rounds
    );
    assert!(one.content.ends_with(&rounds), "{}", one.content);
}

#[test]
fn a_unit_with_one_fix_gets_no_such_file_not_even_after_a_requeue() {
    let factory = Factory::new(&[], None);
    factory
        .session(writes("one"))
        .session(asks_for(RINGS_TWICE))
        .session(stops());
    let settled = factory.work();
    Tracker::new(&mut factory.harness.store())
        .requeue(settled[0].unit, "try again", factory.harness.clock.now())
        .unwrap();
    factory
        .session(writes("two"))
        .session(passes())
        .work_until_it_opens();
    let named = names_the_file(&factory);
    assert_eq!(named, vec![false; 5 + ASKED_WHAT_ELSE]);
    let gathered: i64 = factory
        .harness
        .sql()
        .query_row(
            "SELECT count(*) FROM effect WHERE kind = 'gather' AND json_extract(input, '$.name') = ?1",
            [GATHERED],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(gathered, 0);
}
