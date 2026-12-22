#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Check, Clock, Cx, Error, Outcome, Stop};
use machines::unit::State;
use serde_json::Value;
use support::{
    GREETING, Harness, SessionPlan, fix_and_gate_with, git, greeting_checks, push_elsewhere,
    ref_of, remote_head,
};
use tracker::{NewUnit, Tracker, Unit, UnitId};

const NOTES: &str = "notes.txt";

fn add_from(harness: &Harness, starts_from: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title: "fix the greeting",
                body: "Make the greeting say hello, world.",
                kind: "unit",
                needs: &[],
                starts_from: Some(starts_from),
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn older_branch(harness: &Harness) -> String {
    let seed = harness.dir.path().join("seed");
    git(
        harness.dir.path(),
        &["clone", "-q", harness.origin.to_str().unwrap(), "seed"],
    );
    git(&seed, &["checkout", "-q", "-b", "older"]);
    std::fs::write(seed.join(NOTES), "begun elsewhere").unwrap();
    git(&seed, &["add", "-A"]);
    git(
        &seed,
        &["commit", "-q", "-m", "work an older harness began"],
    );
    git(
        &seed,
        &["push", "-q", harness.origin.to_str().unwrap(), "older"],
    );
    git(&harness.root, &["fetch", "-q", "origin"]);
    git(&harness.root, &["rev-parse", "origin/older"])
}

fn gate_and_hand_back(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let mut gate = vec![Check::may_change([GREETING, NOTES]).unwrap()];
    gate.extend(greeting_checks());
    match fix_and_gate_with(cx, unit, &gate)? {
        Ok((_, checked)) => Ok(Outcome::HandedBack {
            why: format!("checked {}", checked.commit()),
        }),
        Err(outcome) => Ok(outcome),
    }
}

fn step(harness: &Harness, attempt: u32, kind: &str, column: &str) -> Value {
    let text: String = harness
        .sql()
        .query_row(
            &format!(
                "SELECT {column} FROM effect WHERE attempt = ?1 AND kind = ?2 ORDER BY seq LIMIT 1"
            ),
            rusqlite::params![attempt, kind],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn run_next(harness: &Harness, program: lane::Program) -> lane::Settled {
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        program,
        &claim,
    )
}

#[test]
fn a_unit_from_an_older_branch_starts_there_and_its_gate_diffs_from_where_it_meets_the_remote_tip()
{
    let harness = Harness::new();
    let seed = remote_head(&harness);
    let older = older_branch(&harness);
    push_elsewhere(&harness.origin, "other.txt", "landed meanwhile");
    let tip = remote_head(&harness);
    add_from(&harness, &older);
    harness.plan(SessionPlan::done("hello, world"));
    let settled = run_next(&harness, gate_and_hand_back);
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
    let input = step(&harness, 1, "workspace", "input");
    assert_eq!(input["starts_from"], older.as_str());
    let workspace = step(&harness, 1, "workspace", "result");
    assert_eq!(workspace["head"], older.as_str());
    assert_eq!(workspace["base"], tip.as_str());
    let checked = step(&harness, 1, "check", "result");
    assert_eq!(checked["verdict"], "pass", "{checked}");
    assert_eq!(checked["diffed_from"], seed.as_str());
    let first = git(
        &harness.root,
        &["rev-list", "--max-parents=0", &harness.branch(1)],
    );
    assert_eq!(first, seed);
    assert_eq!(
        git(
            &harness.root,
            &["rev-parse", &format!("{}~1", harness.branch(1))]
        ),
        older,
        "the session's work sits on the commit the unit started from"
    );
}

#[test]
fn the_attempt_after_a_hand_back_keeps_the_branch_rather_than_starting_over() {
    let harness = Harness::new();
    let older = older_branch(&harness);
    add_from(&harness, &older);
    harness.plan(SessionPlan::done("hello, world"));
    run_next(&harness, gate_and_hand_back);
    let handed_back = git(&harness.root, &["rev-parse", &harness.branch(1)]);
    assert_ne!(handed_back, older);
    harness.plan(SessionPlan::says(lane::Submitted::Done, "already right"));
    let settled = run_next(&harness, gate_and_hand_back);
    assert_eq!(settled.attempt, 2);
    let workspace = step(&harness, 2, "workspace", "result");
    assert_eq!(workspace["head"], handed_back.as_str());
}

#[test]
fn a_start_commit_missing_from_the_checkout_fails_the_workspace_step_by_name_and_escalates() {
    let harness = Harness::new();
    let missing = "1111111111111111111111111111111111111111";
    let id = add_from(&harness, missing);
    let settled = run_next(&harness, gate_and_hand_back);
    let Err(Stop::Broken(error @ Error::StartMissing { .. })) = &settled.ended else {
        panic!("{settled:?}");
    };
    let said = error.to_string();
    assert!(
        said.starts_with(&format!("unit {id} starts from commit {missing}")),
        "{said}"
    );
    let unit = Tracker::new(&mut harness.store()).show(id).unwrap().0;
    assert_eq!(unit.state, State::Stuck);
    assert!(ref_of(&harness, &format!("refs/heads/{}", harness.branch(1))).is_none());
}

#[test]
fn a_workspace_step_journaled_before_units_could_start_from_a_commit_replays_unchanged() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let first = Cx::new(&mut setup, &claim).workspace().unwrap();
    let recorded: String = harness
        .sql()
        .query_row(
            "SELECT input FROM effect WHERE kind = 'workspace'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(recorded, r#"{"remote":"origin","branch":"main"}"#);
    let replayed = Cx::new(&mut setup, &claim).workspace().unwrap();
    assert_eq!(replayed, first);
}

#[test]
fn tidy_deletes_a_start_ref_once_its_unit_is_dropped() {
    let harness = Harness::new();
    let seed = remote_head(&harness);
    let id = add_from(&harness, &seed);
    let pinned = lane::start_ref(id);
    git(&harness.root, &["update-ref", &pinned, &seed]);
    let mut store = harness.store();
    let tidied = lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert!(tidied.deleted_refs.is_empty(), "{tidied:?}");
    assert_eq!(ref_of(&harness, &pinned), Some(seed));
    Tracker::new(&mut harness.store())
        .drop_unit(id, "not needed", harness.clock.now())
        .unwrap();
    let tidied = lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert_eq!(tidied.deleted_refs, std::slice::from_ref(&pinned));
    assert!(ref_of(&harness, &pinned).is_none());
}
