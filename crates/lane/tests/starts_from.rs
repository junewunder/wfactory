#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Check, Clock, Cx, Error, Outcome, Stop};
use machines::unit::State;
use serde_json::Value;
use support::{
    DROPPED, GREETING, Harness, Rewind, SessionPlan, captured, exited, fix_and_gate_with,
    fix_and_land, git, greeting_checks, push_elsewhere, ref_of, remote_file, remote_head,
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

fn repairs(harness: &Harness, plan: SessionPlan) {
    repairs_added(harness, plan, |rewind| {
        rewind.now();
        add_from(harness, &rewind.dropped);
    });
}

fn repairs_added(harness: &Harness, plan: SessionPlan, added: impl FnOnce(&Rewind)) {
    harness.check_ends("suite", vec![exited(0)]);
    let rewind = Rewind::of_a_bad_landing(harness);
    git(&harness.root, &["fetch", "-q", "origin"]);
    added(&rewind);
    harness.plan(plan);
    let (settled, capture) = captured(|| run_next(harness, fix_and_land));
    let ended = &settled.ended;
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    assert!(capture.named("base.rewound").is_empty());
    let kept = capture.named("workspace.start_taken_off");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["start"], rewind.dropped);
}

#[test]
fn a_unit_started_from_a_landing_taken_off_the_branch_lands_it_with_its_own_work() {
    let harness = Harness::new();
    repairs(&harness, SessionPlan::done("hello, world"));
    assert_eq!(remote_file(&harness, DROPPED), "a bad landing");
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
}

#[test]
fn a_unit_started_from_a_landing_taken_off_the_branch_lands_its_repair_of_it() {
    let harness = Harness::new();
    let plan = SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(DROPPED, "repaired")
    };
    repairs(&harness, plan);
    assert_eq!(remote_file(&harness, DROPPED), "repaired");
}

#[test]
fn a_unit_started_from_a_landing_taken_off_the_branch_later_lands_without_it() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let rewind = Rewind::of_a_bad_landing(&harness);
    git(&harness.root, &["fetch", "-q", "origin"]);
    add_from(&harness, &rewind.dropped);
    harness.plan(SessionPlan {
        git_first: vec![rewind.args()],
        ..SessionPlan::done("hello, world")
    });
    let (settled, capture) = captured(|| run_next(&harness, fix_and_land));
    let ended = &settled.ended;
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    rewind.assert_landed_without_it(&harness, &capture);
}

#[test]
fn a_unit_started_from_an_older_commit_of_the_branch_leaves_a_later_drop_it_merged() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    add_from(&harness, &remote_head(&harness));
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let workspace = Cx::new(&mut setup, &claim).workspace().unwrap();
    let rewind = Rewind::of_a_bad_landing(&harness);
    git(&workspace.path, &["pull", "-q", "origin", "main"]);
    harness.plan(SessionPlan {
        git_first: vec![rewind.args()],
        ..SessionPlan::done("hello, world")
    });
    let (settled, capture) = captured(|| {
        lane::run(
            &mut harness.setup(&mut harness.store(), &harness.worker),
            fix_and_land,
            &claim,
        )
    });
    let ended = &settled.ended;
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    rewind.assert_landed_without_it(&harness, &capture);
}

#[test]
fn a_unit_whose_start_was_taken_off_the_branch_while_it_was_queued_still_lands_it() {
    let harness = Harness::new();
    repairs_added(&harness, SessionPlan::done("hello, world"), |rewind| {
        add_from(&harness, &rewind.dropped);
        rewind.now();
    });
    assert_eq!(remote_file(&harness, DROPPED), "a bad landing");
}

#[test]
fn a_start_that_landed_and_was_taken_off_after_the_unit_was_cut_from_it_is_left_behind() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let older = older_branch(&harness);
    let seed = remote_head(&harness);
    add_from(&harness, &older);
    let origin = harness.origin.to_str().unwrap();
    let main_at = |tip: &str| {
        ["--git-dir", origin, "update-ref", "refs/heads/main", tip]
            .map(String::from)
            .to_vec()
    };
    harness.plan(SessionPlan {
        git_first: vec![
            main_at(&older),
            ["fetch", "-q", "origin"].map(String::from).to_vec(),
            main_at(&seed),
        ],
        ..SessionPlan::done("hello, world")
    });
    let (settled, capture) = captured(|| run_next(&harness, fix_and_land));
    let ended = &settled.ended;
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    let files = git(&harness.origin, &["ls-tree", "--name-only", "main"]);
    assert!(!files.contains(NOTES), "{files}");
    assert_eq!(capture.named("base.rewound")[0]["cut_from"], older);
    assert!(capture.named("workspace.start_taken_off").is_empty());
}

#[test]
fn a_start_taken_off_the_branch_is_left_behind_when_an_older_build_did_not_say_when() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let rewind = Rewind::of_a_bad_landing(&harness);
    git(&harness.root, &["fetch", "-q", "origin"]);
    rewind.now();
    add_from(&harness, &rewind.dropped);
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    Cx::new(&mut setup, &claim).workspace().unwrap();
    let forgets = "DROP TRIGGER effect_ends_once;
        UPDATE effect SET result = json_remove(result, '$.start_taken_off')";
    harness.sql().execute_batch(forgets).unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let (settled, capture) = captured(|| lane::run(&mut setup, fix_and_land, &claim));
    let ended = &settled.ended;
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    rewind.assert_landed_without_it(&harness, &capture);
}
