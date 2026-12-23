#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::process::Command;

use lane::{
    BASE_SYNC_STEP, Clock, PULL_REQUEST_MERGE_STEP, PULL_REQUEST_PUSH_STEP, PULL_REQUEST_SYNC_STEP,
    RESOLVE_STEP, REVIEW_STEP,
};
use store::Store;
use tracker::{PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP, Tracker};
use wf::{Cause, SignedDuration, Timestamp, UnitId, Value, json};

struct Journal {
    dir: tempfile::TempDir,
    store: Store,
    now: Timestamp,
}

type Step = (&'static str, Value, Value);

fn check(head: &str, result: Value) -> Step {
    (
        "check",
        json!({"name": "xtask_check", "commit": head}),
        result,
    )
}

fn passed(head: &str) -> Step {
    check(head, json!({"verdict":"pass"}))
}

fn opened(head: &str) -> Step {
    (
        PULL_REQUEST_STEP,
        json!({"commit":head}),
        json!({"number":7, "head":head}),
    )
}

fn pushed(head: &str) -> Step {
    (
        PULL_REQUEST_PUSH_STEP,
        json!({"number":7, "head":head}),
        json!({"pushed":"to", "head":head}),
    )
}

fn merged(head: &str) -> Step {
    (
        PULL_REQUEST_MERGE_STEP,
        json!({"number":7,"head":head}),
        json!({"merge":"merged","commit":"merge"}),
    )
}

fn landed() -> Step {
    (
        PULL_REQUEST_LANDED_STEP,
        json!({"number":7, "commit":"merge"}),
        json!({"commit":"merge","files":"same_as_gated"}),
    )
}

fn session(said: &str) -> Step {
    ("session", json!({}), json!({"said":said}))
}

impl Journal {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(
            &dir.path().join(wf::DATABASE_FILE),
            uuid::Uuid::from_u128(1),
        )
        .unwrap();
        Self {
            dir,
            store,
            now: wf::SystemClock.now(),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = support::wfactory();
        command
            .current_dir(self.dir.path())
            .env("WF_STATE_DIR", self.dir.path())
            .arg("landings")
            .args(args);
        command
    }

    fn add(&mut self, title: &str) -> UnitId {
        let mut tracker = Tracker::new(&mut self.store);
        let unit = tracker.add(title, "", "issue", self.now).unwrap();
        let claim = tracker
            .claim("lane", SignedDuration::from_hours(1), self.now)
            .unwrap()
            .unwrap();
        assert_eq!(claim.unit.id, unit);
        unit
    }

    fn record(&self, unit: UnitId, attempt: u32, minutes_ago: i64, steps: &[Step]) {
        let conn = self.store.sql().unwrap();
        let start = (self.now - SignedDuration::from_mins(minutes_ago)).as_millisecond();
        for (seq, (kind, input, result)) in (0_i64..).zip(steps) {
            let at = start + seq * 1000;
            conn.execute(
                "INSERT INTO effect(unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                (unit.0, attempt, seq, kind, input.to_string(), at),
            ).unwrap();
            conn.execute(
                "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
                (result.to_string(), at + 100, conn.last_insert_rowid()),
            )
            .unwrap();
        }
    }

    fn stick(&mut self, title: &str, cause: Cause) {
        let unit = self.add(title);
        Tracker::new(&mut self.store)
            .escalate_with_cause(unit, 1, "stopped", cause, self.now)
            .unwrap();
    }
}

#[test]
fn one_recheck_wastes_the_pass_on_the_first_head_and_only_one_sync_merges_the_base() {
    let mut journal = Journal::new();
    let unit = journal.add("Name the files");
    let sync = |before: &str, after: &str| {
        (
            BASE_SYNC_STEP,
            json!({"head":before, "merge_base_branch":true}),
            json!({"head":after}),
        )
    };
    journal.record(
        unit,
        1,
        15,
        &[
            session("done"),
            passed("a"),
            (REVIEW_STEP, json!({}), json!({"reviewed":"pass","job":3})),
            opened("a"),
            sync("a", "b"),
            pushed("b"),
            passed("b"),
            sync("b", "b"),
            merged("b"),
            landed(),
        ],
    );
    let old = journal.add("Old change");
    journal.record(
        old,
        1,
        180,
        &[passed("c"), opened("c"), merged("c"), landed()],
    );
    let direct = journal.add("Direct push");
    journal.record(
        direct,
        1,
        1,
        &[("push", json!({}), json!({"push":"landed"}))],
    );
    journal.stick("Behind again", Cause::BaseKeptMoving);
    journal.stick("Other failure", Cause::FixRounds);
    journal.stick("Conflicts again", Cause::ConflictRounds);

    let all = support::answers(journal.command(&["--json"]));
    assert_eq!(all["landed"].as_array().unwrap().len(), 2);
    assert_eq!(all["wasted_gate_runs_per_landed_change"], 0.5);
    assert_eq!(
        all["stuck"],
        json!([
            {"title":"Behind again","unit":4,"cause":"base_kept_moving"},
            {"title":"Conflicts again","unit":6,"cause":"conflict_rounds"}
        ])
    );
    let recent = support::answers(journal.command(&["--since", "1h", "--json"]));
    assert_eq!(
        recent["landed"],
        json!([{
            "title":"Name the files", "unit":1, "sessions":2, "gate_runs":2, "wasted_gate_runs":1,
            "base_merges":1, "clean_merges":1, "merges_by_session":0, "conflict_sessions":0,
            "open_to_merge_ms":6000
        }])
    );
    assert_eq!(recent["wasted_gate_runs_per_landed_change"], 1.0);
    let text = String::from_utf8(support::succeeds(journal.command(&[])).stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert!(lines[1].starts_with("Name the files (unit 1)"), "{text}");
    assert!(lines[1].ends_with("6s"), "{text}");
    assert_eq!(lines[3], "Wasted gate runs per landed change  0.50");
    assert_eq!(lines[4], "Stuck on a moving base");
    assert!(lines[5].starts_with("Behind again (unit 4)"));
}

#[test]
fn a_failed_gate_then_a_fix_lands_without_waste_even_after_resuming_the_attempt() {
    let github = support::github::GitHub::with_a_ready_issue();
    github.world.gate_needs_lines(2);
    github.works_the_issue();
    let report = || support::answers(github.runs(&["landings", "--json"]));
    let waiting = report();
    assert_eq!(waiting["landed"], json!([]));
    assert_eq!(waiting["wasted_gate_runs_per_landed_change"], Value::Null);
    github.lands_what_is_finished();
    let result = report();
    let change = &result["landed"][0];
    assert_eq!(change["sessions"], 3, "{result}");
    assert_eq!(
        change["gate_runs"], 2,
        "Count the two gate runs once each, leaving out the status post"
    );
    assert_eq!(
        change["wasted_gate_runs"], 0,
        "A failed gate is never a wasted pass"
    );
}

#[test]
fn a_hand_back_keeps_the_work_once_and_reusing_a_pass_adds_no_run() {
    let mut journal = Journal::new();
    let unit = journal.add("Try again");
    journal.record(unit, 1, 90, &[session("done"), passed("a"), opened("a")]);
    let now = journal.now;
    tracker::Runs::new(&mut journal.store)
        .do_not_count(unit, 1, "handed back", now)
        .unwrap();
    let mut tracker = Tracker::new(&mut journal.store);
    tracker.release(unit, 1, "handed back", now).unwrap();
    let claim = tracker
        .claim("lane", SignedDuration::from_hours(1), now)
        .unwrap()
        .unwrap();
    assert_eq!(claim.attempt, 2);
    journal.record(
        unit,
        2,
        10,
        &[
            check("a", json!({"verdict":"pass","reused_from":2})),
            opened("a"),
            pushed("b"),
            check("b", json!({"verdict":"pass","reused_session_run":3})),
            merged("b"),
            landed(),
        ],
    );
    let result = support::answers(journal.command(&["--since", "1h", "--json"]));
    let change = &result["landed"][0];
    assert_eq!(change["sessions"], 1);
    assert_eq!(change["gate_runs"], 1, "Count the original run only");
    assert_eq!(
        change["wasted_gate_runs"], 1,
        "The final head reused a session pass"
    );
    assert_eq!(
        change["open_to_merge_ms"], 4_803_000,
        "Time the same pull request from its first opening"
    );
}

#[test]
fn conflict_detection_and_partial_resolution_leave_one_merge_to_two_sessions() {
    let mut journal = Journal::new();
    let unit = journal.add("Settle conflicts");
    let conflicts = json!({"head":"a", "conflicted":["one","two"], "base":"base"});
    let sync = json!({"head":"a","merge_base_branch":true});
    journal.record(
        unit,
        1,
        10,
        &[
            passed("a"),
            opened("a"),
            (BASE_SYNC_STEP, sync.clone(), conflicts.clone()),
            (PULL_REQUEST_SYNC_STEP, sync, conflicts),
            (
                RESOLVE_STEP,
                json!({"head":"a"}),
                json!({"head":"a","conflicted":["one"]}),
            ),
            session("waits"),
            (tracker::WAIT_STEP, json!({}), json!({})),
            session("done"),
            passed("b"),
            pushed("b"),
            (
                PULL_REQUEST_SYNC_STEP,
                json!({"head":"b","merge_base_branch":false}),
                json!({"head":"other"}),
            ),
            (
                PULL_REQUEST_SYNC_STEP,
                json!({"head":"other","merge_base_branch":true}),
                json!({"head":"other","conflicted":["one"]}),
            ),
            (RESOLVE_STEP, json!({"head":"other"}), json!({"head":"c"})),
            pushed("c"),
            passed("c"),
            merged("c"),
            landed(),
        ],
    );
    let result = support::answers(journal.command(&["--json"]));
    let change = &result["landed"][0];
    assert_eq!(change["conflict_sessions"], 2);
    assert_eq!(change["merges_by_session"], 1);
    assert_eq!(change["clean_merges"], 1);
    assert_eq!(change["base_merges"], 2);
}

#[test]
fn a_comparison_with_the_base_and_an_abandoned_conflict_do_not_inflate_the_landing() {
    let mut journal = Journal::new();
    let unit = journal.add("Follow the pushed head");
    journal.record(
        unit,
        1,
        30,
        &[
            check("first", json!({"verdict":"fail"})),
            (
                tracker::GATE_BASE_STEP,
                json!({"commit":"first","check":"xtask_check"}),
                json!({"base":"main"}),
            ),
            passed("main"),
            passed("fixed"),
            opened("fixed"),
            (
                PULL_REQUEST_SYNC_STEP,
                json!({"head":"fixed","merge_base_branch":true}),
                json!({"head":"fixed","conflicted":["file"]}),
            ),
            session("hands_back"),
        ],
    );
    journal.record(
        unit,
        2,
        5,
        &[
            check("fixed", json!({"verdict":"pass","reused_from":4})),
            opened("fixed"),
            (
                tracker::WAIT_STEP,
                json!({"on":[{"probe":{"name":lane::STACK_LANDER_PR_PROBE,"arg":"7@new/t1.a2"}}]}),
                json!({}),
            ),
            landed(),
        ],
    );
    let result = support::answers(journal.command(&["--json"]));
    let change = &result["landed"][0];
    assert_eq!(
        change["gate_runs"], 2,
        "Leave out checks of the base for comparison"
    );
    assert_eq!(
        change["wasted_gate_runs"], 1,
        "The last probe saw another head"
    );
    assert_eq!(change["conflict_sessions"], 1);
    assert_eq!(
        change["base_merges"], 0,
        "A hand-back left the conflict unresolved"
    );
}
