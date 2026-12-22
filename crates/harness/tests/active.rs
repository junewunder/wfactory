#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::Timestamp;
use store::Store;
use support::{World, git};
use tracker::{Runs, Up};
use wf::{Value, json};

fn active(world: &World, rev: &str) -> (Option<i32>, Value) {
    let ran = world.usual(&["active", "--json", rev]).output().unwrap();
    let said = serde_json::from_slice(&ran.stdout).unwrap_or(Value::Null);
    (ran.status.code(), said)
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

    let state = repo.parent().unwrap().join("state");
    let build = os::Build::of(b"stand-in");
    let mut store = Store::open(&state.join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
    let now = Timestamp::UNIX_EPOCH;
    let mut runs = Runs::new(&mut store);
    let up = Up {
        lanes: Some(1),
        ..Up::default()
    };
    let run = runs.up(&up, now).unwrap().run;
    runs.move_to_build(&run, &build, || now).unwrap();
    drop(store);
    os::write_program(
        state.join("run").join(build.hex()).join("wfactory"),
        format!("#!/bin/sh\necho 'wfactory wfactory {built} (store schema 7)'\n"),
    )
    .unwrap();

    let told = |rev: &str, answer: &str| json!({"rev": rev, "revision": built, "answer": answer});
    assert_eq!(active(&world, &built), (Some(0), told(&built, "held")));
    assert_eq!(active(&world, &after), (Some(1), told(&after, "not_held")));

    let database = state.join("state.db");
    std::fs::remove_file(&database).unwrap();
    std::fs::create_dir(&database).unwrap();
    assert_eq!(
        active(&world, &after),
        (Some(75), Value::Null),
        "a store that cannot be opened is not an answer of not held"
    );
}
