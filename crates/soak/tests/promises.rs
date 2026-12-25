#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, params};
use soak::breaches;
use store::Store;
use tracker::{EndValue, NewText, Tracker, UnitId};

const TTL: SignedDuration = SignedDuration::from_secs(60);

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Run {
    dir: tempfile::TempDir,
}

impl Run {
    fn of(work: impl FnOnce(&mut Tracker<'_>)) -> Run {
        let run = Run {
            dir: tempfile::tempdir().unwrap(),
        };
        let (layer, guard) = logdb::open(&run.log(), String::from("fixture"), |error| {
            panic!("the log writer failed: {error}")
        })
        .unwrap();
        test_log::captured_by(layer, || {
            let mut store = Store::open(&run.state(), uuid::Uuid::from_u128(1)).unwrap();
            work(&mut Tracker::new(&mut store));
        });
        drop(guard);
        run
    }

    fn handed_back_and_claimed_by_another_lane() -> Run {
        let run = Run::of(|tracker| {
            let unit = tracker.add("Write a", "", "unit", at(0)).unwrap();
            claims(tracker, "lane-1", 1);
            tracker.renew(unit, 1, TTL, at(2)).unwrap();
            tracker.renew(unit, 1, TTL, at(3)).unwrap();
            tracker.release(unit, 1, "try again", at(4)).unwrap();
            claims(tracker, "lane-2", 4);
            tracker.finish(unit, 2, "written", at(8)).unwrap();
        });
        run.job("t1.a1.s0", 1, Some(4));
        run.job("t1.a2.s0", 4, Some(8));
        run
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state.db")
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("log.db")
    }

    fn job(&self, tag: &str, launched: i64, ended: Option<i64>) {
        Connection::open(self.state())
            .unwrap()
            .execute(
                "INSERT INTO job (name, tag, state, spec, launched_at, ended_at) VALUES (?1, ?1, ?2, '{}', ?3, ?4)",
                params![
                    tag,
                    if ended.is_some() { "exited" } else { "running" },
                    at(launched).as_millisecond(),
                    ended.map(|ended| at(ended).as_millisecond())
                ],
            )
            .unwrap();
    }

    fn edit_store(&self, sql: &str) {
        let changed = Connection::open(self.state()).unwrap().execute(sql, []);
        assert_eq!(changed.unwrap(), 1, "{sql}");
    }

    fn edit_log(&self, sql: &str) {
        let changed = Connection::open(self.log()).unwrap().execute(sql, []);
        assert_eq!(changed.unwrap(), 1, "{sql}");
    }

    fn rewrite_transition(&self, id: i64, from: &str, event: &str, to: &str, actor: &str) {
        self.edit_store(&format!(
            "UPDATE transition SET from_state = '{from}', event = '{event}', to_state = '{to}', actor = '{actor}' WHERE id = {id}"
        ));
        self.edit_log(&format!(
            "UPDATE event SET fields = json_set(fields, '$.from', '{from}', '$.event', '{event}', '$.to', '{to}', '$.actor', '{actor}')
             WHERE id = (SELECT id FROM transition ORDER BY id LIMIT 1 OFFSET {id} - 1)"
        ));
    }

    fn breaches(&self) -> Vec<String> {
        let found = breaches(self.dir.path()).unwrap();
        found.iter().map(ToString::to_string).collect()
    }
}

fn claims(tracker: &mut Tracker<'_>, holder: &str, second: i64) -> UnitId {
    let claim = tracker.claim(holder, TTL, at(second)).unwrap().unwrap();
    claim.unit.id
}

#[test]
fn a_unit_handed_back_and_claimed_by_another_lane_is_no_breach_and_neither_database_changes() {
    let run = Run::handed_back_and_claimed_by_another_lane();
    let read = || [run.state(), run.log()].map(|path| std::fs::read(path).unwrap());
    let before = read();
    assert_eq!(run.breaches(), Vec::<String>::new());
    assert!(before == read(), "the check changed a database");
}

#[test]
fn an_edited_unit_that_finishes_with_a_value_is_no_breach_though_the_log_has_neither_text() {
    let run = Run::of(|tracker| {
        let unit = tracker.add("Write a", "Once.", "unit", at(0)).unwrap();
        for (second, body) in [(1, "Twice."), (2, "Thrice.")] {
            let new = NewText {
                body: Some(body),
                ..NewText::default()
            };
            tracker.edit(unit, &new, "miscounted", at(second)).unwrap();
        }
        claims(tracker, "lane-1", 3);
        let value = EndValue::of("written thrice").unwrap();
        tracker
            .finish_with(unit, 1, "written", Some(value), at(4))
            .unwrap();
    });
    assert_eq!(run.breaches(), Vec::<String>::new());

    run.edit_log(
        "DELETE FROM event WHERE id = (SELECT max(id) FROM transition WHERE event = 'edit')",
    );
    let found = run.breaches();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("by edit of owner 2 times in state.db and 1 times in log.db"),
        "{found:?}"
    );
}

#[test]
fn a_second_claim_inside_the_first_holders_span_is_one_breach() {
    let run = Run::handed_back_and_claimed_by_another_lane();
    run.rewrite_transition(2, "queued", "claim", "claimed", "lane-3");
    assert_eq!(
        run.breaches(),
        [
            "Write a (unit 1) was claimed by lane-3 (attempt 1) at 2027-01-15T08:00:02Z while lane-1 still held it (attempt 1, claimed at 2027-01-15T08:00:01Z)"
        ]
    );
}

#[test]
fn two_holders_who_each_hand_the_unit_back_are_one_breach() {
    let run = Run::of(|tracker| {
        let unit = tracker.add("Write a", "", "unit", at(0)).unwrap();
        claims(tracker, "lane-1", 1);
        for second in 2..5 {
            tracker.renew(unit, 1, TTL, at(second)).unwrap();
        }
    });
    run.rewrite_transition(2, "queued", "claim", "claimed", "lane-3");
    run.rewrite_transition(3, "claimed", "release", "queued", "lane-1");
    run.rewrite_transition(4, "claimed", "release", "queued", "lane-3");
    let found = run.breaches();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("was claimed by lane-3"), "{found:?}");
}

#[test]
fn a_third_claim_over_a_second_double_claim_is_told_too() {
    let run = Run::handed_back_and_claimed_by_another_lane();
    run.rewrite_transition(2, "queued", "claim", "claimed", "lane-3");
    run.rewrite_transition(6, "queued", "claim", "claimed", "lane-4");
    let found = run.breaches();
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[1].contains("claimed by lane-4"), "{found:?}");
    assert!(found[1].contains("while lane-2 still held it"), "{found:?}");
}

#[test]
fn a_transition_from_a_state_the_one_before_did_not_end_in_is_one_breach() {
    let run = Run::handed_back_and_claimed_by_another_lane();
    run.rewrite_transition(6, "landing", "land", "done", "lander");
    assert_eq!(
        run.breaches(),
        [
            "Write a (unit 1) went from landing to done by land at 2027-01-15T08:00:08Z, but the transition before it, claim, left it claimed"
        ]
    );
}

#[test]
fn overlapping_jobs_of_two_attempts_are_one_breach_however_many_jobs_overlap() {
    let run = Run::handed_back_and_claimed_by_another_lane();
    run.job("t1.a1.e5.j0.r1", 3, Some(6));
    run.job("t1.a1.e5.c0.r1", 3, None);
    run.job("t2.a3.s0", 3, Some(6));
    run.job("someone-elses", 0, None);
    assert_eq!(
        run.breaches(),
        [
            "Write a (unit 1) had jobs of two attempts alive at once: job 3 of attempt 1 (2027-01-15T08:00:03Z to 2027-01-15T08:00:06Z) and job 2 of attempt 2 (2027-01-15T08:00:04Z to 2027-01-15T08:00:08Z)"
        ]
    );
}

#[test]
fn a_transition_deleted_from_the_log_is_one_breach_even_among_identical_renewals() {
    for (event, breach) in [
        (
            "release",
            "Write a (unit 1) went from claimed to queued by release of lane-1 1 times in state.db and 0 times in log.db, with the detail {\"attempt\":1,\"cause\":\"unclassified\"}",
        ),
        (
            "renew",
            "Write a (unit 1) went from claimed to claimed by renew of lane-1 2 times in state.db and 1 times in log.db, with the detail {\"attempt\":1}",
        ),
    ] {
        let run = Run::handed_back_and_claimed_by_another_lane();
        run.edit_log(&format!(
            "DELETE FROM event WHERE id = (SELECT max(id) FROM transition WHERE event = '{event}')"
        ));
        assert_eq!(run.breaches(), [breach]);
    }
}

#[test]
fn a_logged_transition_dropped_and_another_repeated_are_two_breaches_though_the_counts_agree() {
    let run = Run::handed_back_and_claimed_by_another_lane();
    run.edit_log(
        "DELETE FROM event WHERE id = (SELECT id FROM transition WHERE event = 'release')",
    );
    run.edit_log(
        "INSERT INTO event (at, level, target, name, span, invocation, fields)
         SELECT at, level, target, name, span, invocation, fields FROM event
         WHERE id = (SELECT id FROM transition WHERE event = 'finish')",
    );
    let found = run.breaches();
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].contains("by finish of lane-2 1 times in state.db and 2 times in log.db"));
    assert!(found[1].contains("by release of lane-1 1 times in state.db and 0 times in log.db"));
}

#[test]
fn a_logged_transition_the_store_lacks_is_a_breach() {
    let run = Run::handed_back_and_claimed_by_another_lane();
    run.edit_store("DELETE FROM transition WHERE event = 'finish'");
    let found = run.breaches();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("0 times in state.db and 1 times in log.db"));
}
