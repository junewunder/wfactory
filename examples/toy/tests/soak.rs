#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::Parser;
use jiff::Timestamp;
use soak::{Clock, Options, Programs};
use test_services::command_in_world;

const BOUND: Duration = Duration::from_secs(120);
const STALL_MS: i64 = 1000;

fn units_done(repo: &Path) -> i64 {
    let mut db = rusqlite::Connection::open(repo.join(".wf/state.db")).unwrap();
    db.busy_handler(Some(os::retry_while_busy)).unwrap();
    db.query_row(
        "SELECT count(*) FROM unit WHERE state = 'done'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on real services measures its deadline on the clock"
)]
fn clock_that_passes_the_bound_once_two_units_are_done(repo: &Path) -> impl Fn() -> Instant {
    move || {
        if units_done(repo) == 2 {
            Instant::now() + BOUND
        } else {
            Instant::now()
        }
    }
}

fn session_ms(repo: &Path, unit: i64) -> i64 {
    let db = rusqlite::Connection::open(repo.join(".wf/state.db")).unwrap();
    db.query_row(
        "SELECT ended_at - started_at FROM effect WHERE unit = ?1 AND kind = 'session'",
        [unit],
        |row| row.get(0),
    )
    .unwrap()
}

fn holder_at_the_first_claim(repo: &Path, unit: i64) -> String {
    let db = rusqlite::Connection::open(repo.join(".wf/state.db")).unwrap();
    db.query_row(
        "SELECT actor FROM transition WHERE machine = 'unit' AND subject = ?1 AND event = 'claim' ORDER BY id LIMIT 1",
        [unit],
        |row| row.get(0),
    )
    .unwrap()
}

fn stdout_of(program: &str, args: &[&str], dir: &Path) -> String {
    let output = command_in_world(program, dir)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{program} {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn services_of(repo: &Path) -> String {
    let id = store::Store::open(&repo.join(".wf/state.db"), uuid::Uuid::nil())
        .unwrap()
        .id()
        .simple()
        .to_string();
    let tail = &id[id.len() - 8..];
    let listed = [
        "--user",
        "list-units",
        "--state=active,activating,deactivating,reloading",
        "--plain",
        "--no-legend",
        &format!("wf-*{tail}*"),
    ];
    stdout_of("systemctl", &listed, repo)
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on real services reads their leases on the clock"
)]
#[test]
fn a_held_worker_is_reported_still_moving_beside_two_landed_units_one_of_them_stalled_and_nothing_runs_on()
 {
    let dir = tempfile::tempdir().unwrap();
    let reproductions = dir.path().join("reproductions");
    let programs = Programs {
        toy: PathBuf::from(env!("CARGO_BIN_EXE_toy")),
        toy_seed: PathBuf::from(env!("CARGO_BIN_EXE_toy-seed")),
    };
    let options = Options::parse_from([
        "soak",
        &format!("--for={}s", BOUND.as_secs()),
        "--function=slugify",
        "--function=clamp",
        "--function=chunks",
        "--hold=clamp",
        "--seed=7",
        "--faults=stalled-worker",
        "--dir",
        dir.path().to_str().unwrap(),
        "--reproductions",
        reproductions.to_str().unwrap(),
    ]);
    let repo = dir.path().join("world/repo");
    let elapsing = clock_that_passes_the_bound_once_two_units_are_done(&repo);
    let clock = Clock {
        elapsing: &elapsing,
        wall: &Timestamp::now,
    };
    let mut report = Vec::new();
    let exit = soak::run(&programs, &options, clock, &mut report).unwrap();
    let holder = holder_at_the_first_claim(&repo, 2);
    let report = String::from_utf8(report).unwrap();
    let recovery = report
        .lines()
        .find(|line| line.starts_with("  fault 1, stalled-worker on unit 3: injected at "))
        .unwrap();
    assert!(
        recovery.contains(", undone at ") && recovery.contains(", recovered after "),
        "{recovery}"
    );
    assert_eq!(
        report
            .replace(&holder, "LANE")
            .replace(recovery, "  RECOVERY"),
        "faults planned from seed 7, one at a time:\n  \
         1. stalled-worker for 1s once unit 3 has its session step open\n\
         fault 1, stalled-worker: injected\n\
         fault 1, stalled-worker: undone\n\
         2 of 3 units done, 0 neither done nor explained; stopped when --for had passed\n\
         done:\n  \
         Write chunks (unit 3): done, attempts 1\n  \
         Write slugify (unit 1): done, attempts 1\n\
         still moving:\n  \
         Write clamp (unit 2): claimed, attempts 1: held by LANE, which is live\n\
         recovery from each fault:\n  \
         RECOVERY\n\
         every unit had one holder at a time, every state change is in the log, and only checked work landed\n\
         nothing left behind\n\
         run this plan again: cargo xtask soak --for 2m --lanes 3 --seed 7 --function slugify --function clamp --function chunks --hold clamp --faults stalled-worker\n"
    );
    let (_, rerun) = report.trim_end().rsplit_once("cargo xtask ").unwrap();
    let plan = Options::parse_from(rerun.split(' ')).plan().unwrap();
    assert!(!plan.to_string().is_empty() && report.starts_with(&plan.to_string()));
    assert!(session_ms(&repo, 3) >= STALL_MS, "the stall was not felt");
    assert_eq!(exit, ExitCode::SUCCESS);
    assert_eq!(std::fs::read_dir(&reproductions).unwrap().count(), 0);
    assert_eq!(toy::unwritten_on_remote(&repo).unwrap(), ["clamp"]);
    assert_eq!(services_of(&repo), "", "a service outlived the soak");
}

#[test]
fn the_scripted_workers_can_write_every_function_the_toy_has() {
    assert_eq!(
        soak::functions(),
        toy::FUNCTIONS.map(|function| function.name)
    );
}
