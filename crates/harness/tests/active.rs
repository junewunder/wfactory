#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::Timestamp;
use store::Store;
use support::{World, git};
use tracker::{PULL_REQUEST_LANDED_STEP, Runs, Tracker, Up};
use wf::{SignedDuration, UnitId, Value, json};

fn active(world: &World, rev: &str) -> (Option<i32>, Value) {
    let ran = world.usual(&["active", "--json", rev]).output().unwrap();
    let said = serde_json::from_slice(&ran.stdout).unwrap_or(Value::Null);
    (ran.status.code(), said)
}

fn landed(world: &World) -> (Option<i32>, Value) {
    let ran = world
        .usual(&["active", "--landed", "--json"])
        .output()
        .unwrap();
    let said = serde_json::from_slice(&ran.stdout).unwrap_or(Value::Null);
    (ran.status.code(), said)
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

fn store_of(world: &World) -> Store {
    Store::open(
        &world.at("state").join("state.db"),
        uuid::Uuid::from_u128(1),
    )
    .unwrap()
}

fn commits(world: &World, message: &str) -> String {
    git(
        &world.repo(),
        &["commit", "-q", "--allow-empty", "-m", message],
    );
    git(&world.repo(), &["rev-parse", "HEAD"])
}

fn ups(store: &mut Store, second: i64) {
    let up = Up {
        lanes: Some(1),
        ..Up::default()
    };
    Runs::new(store).up(&up, at(second)).unwrap();
}

fn runs_a_copy_built_at(world: &World, store: &mut Store, revision: &str) {
    let build = os::Build::of(revision.as_bytes());
    let mut runs = Runs::new(store);
    let run = runs.open_run().unwrap().unwrap();
    let now = run.upped_at;
    runs.move_to_build(&run, &build, || now).unwrap();
    os::write_program(
        world
            .at("state")
            .join("run")
            .join(build.hex())
            .join("wfactory"),
        format!("#!/bin/sh\necho 'wfactory wfactory {revision} (store schema 7)'\n"),
    )
    .unwrap();
}

fn lands(store: &mut Store, title: &str, step: &Value, second: i64) -> UnitId {
    let mut tracker = Tracker::new(store);
    let unit = tracker.add(title, "", "issue", at(second)).unwrap();
    let claim = tracker
        .claim("lane", SignedDuration::from_hours(1), at(second))
        .unwrap()
        .unwrap();
    assert_eq!(claim.unit.id, unit);
    let ended = at(second).as_millisecond();
    let conn = store.sql().unwrap();
    conn.execute(
        "INSERT INTO effect(unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 0, ?3, ?4, ?5)",
        (unit.0, claim.attempt, PULL_REQUEST_LANDED_STEP, step.to_string(), ended),
    )
    .unwrap();
    conn.execute(
        "UPDATE effect SET result = '{}', ended_at = ?1 WHERE id = ?2",
        (ended, conn.last_insert_rowid()),
    )
    .unwrap();
    Tracker::new(store)
        .finish(unit, claim.attempt, "landed", at(second))
        .unwrap();
    unit
}

#[test]
fn active_exits_0_when_held_1_when_not_and_75_when_it_cannot_tell() {
    let world = World::new();
    let repo = world.repo();
    let built = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "after"]);
    let after = git(&repo, &["rev-parse", "HEAD"]);

    let (code, said) = active(&world, &built);
    assert_eq!(code, Some(75), "{said}");
    assert_eq!(
        said,
        json!({"rev": built, "revision": null, "answer": "cannot_tell", "why": "no run is open"})
    );

    let mut store = store_of(&world);
    ups(&mut store, 0);
    runs_a_copy_built_at(&world, &mut store, &built);
    drop(store);

    let told = |rev: &str, answer: &str| json!({"rev": rev, "revision": built, "answer": answer});
    assert_eq!(active(&world, &built), (Some(0), told(&built, "held")));
    assert_eq!(active(&world, &after), (Some(1), told(&after, "not_held")));

    let database = world.at("state").join("state.db");
    std::fs::remove_file(&database).unwrap();
    std::fs::create_dir(&database).unwrap();
    assert_eq!(
        active(&world, &after),
        (Some(75), Value::Null),
        "a store that cannot be opened is not an answer of not held"
    );
}

#[test]
fn landed_lists_only_the_unit_the_copy_lacks_even_if_it_landed_before_the_last_up() {
    let world = World::new();
    let before = commits(&world, "before");
    let built = commits(&world, "built");
    let after = commits(&world, "after");

    let mut store = store_of(&world);
    let earlier = json!({"commit": before});
    lands(&mut store, "Of an earlier run", &earlier, 5);
    ups(&mut store, 10);
    lands(&mut store, "Name the files", &earlier, 20);
    let missing = lands(&mut store, "Count the files", &json!({"commit": after}), 30);
    ups(&mut store, 40);
    runs_a_copy_built_at(&world, &mut store, &built);
    let run = Runs::new(&mut store).open_run().unwrap().unwrap();
    assert_eq!((run.started_at, run.upped_at), (at(10), at(40)));
    drop(store);

    assert_eq!(
        landed(&world),
        (
            Some(1),
            json!({
                "run": run.id, "since": at(10), "revision": built, "landed": 2,
                "without": [{
                    "unit": missing, "title": "Count the files", "at": at(30),
                    "commit": after, "answer": "not_held"
                }]
            })
        )
    );
    assert_eq!(active(&world, &before).0, Some(0));
    assert_eq!(active(&world, &after).0, Some(1));

    let ran = world.usual(&["active", "--landed"]).output().unwrap();
    let text = String::from_utf8(ran.stdout).unwrap();
    assert!(
        text.contains(&format!(
            "Count the files (unit {missing})  {after}  not held"
        )),
        "{text}"
    );
    assert!(!text.contains("Name the files"), "{text}");

    let mut store = store_of(&world);
    runs_a_copy_built_at(&world, &mut store, &after);
    drop(store);
    let (code, said) = landed(&world);
    assert_eq!((code, &said["without"]), (Some(0), &json!([])), "{said}");
}

#[test]
fn landed_lists_what_it_cannot_tell_about_with_the_reason() {
    let world = World::new();
    let built = commits(&world, "built");
    let elsewhere = "b".repeat(40);
    let mut store = store_of(&world);
    ups(&mut store, 10);
    lands(
        &mut store,
        "Landed elsewhere",
        &json!({"commit": elsewhere}),
        20,
    );
    lands(&mut store, "Landed unrecorded", &json!({}), 30);
    runs_a_copy_built_at(&world, &mut store, &built);
    drop(store);

    let (code, said) = landed(&world);
    assert_eq!(code, Some(75), "{said}");
    let without = said["without"].as_array().unwrap();
    assert_eq!(without.len(), 2, "{said}");
    let (_, asked) = active(&world, &elsewhere);
    for field in ["answer", "why"] {
        assert_eq!(without[0][field], asked[field]);
    }
    assert_eq!(without[0]["answer"], "cannot_tell");
    assert_eq!(without[1]["answer"], "cannot_tell");
    assert_eq!(without[1]["why"], "the store has no landed commit for it");
}

#[test]
fn landed_says_so_when_no_run_is_open() {
    let world = World::new();
    assert_eq!(
        landed(&world),
        (Some(75), json!({"run": null, "without": []}))
    );
    let mut store = store_of(&world);
    ups(&mut store, 10);
    let mut runs = Runs::new(&mut store);
    let run = runs.down(Some(jiff::SignedDuration::ZERO), at(20)).unwrap();
    runs.close(&run, || at(20)).unwrap();
    drop(store);
    let ran = world.usual(&["active", "--landed"]).output().unwrap();
    assert_eq!(ran.status.code(), Some(75));
    assert_eq!(
        String::from_utf8(ran.stdout).unwrap().trim(),
        "no run is open"
    );
}
