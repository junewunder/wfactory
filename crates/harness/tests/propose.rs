#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::{World, git, logged, succeeds};
use wf::json;

#[test]
fn the_command_refuses_while_proposing_is_off_and_makes_no_gh_call() {
    let world = World::new();
    git(
        &world.repo(),
        &["remote", "set-url", "origin", "https://github.com/o/r.git"],
    );
    let draft = json!({"title": "Sweep the hall", "body": "Dust.", "source_key": "dust"});
    std::fs::write(world.repo().join("draft.json"), draft.to_string()).unwrap();
    let output = world
        .usual(&["propose", "--from", "draft.json"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(
        said.contains("proposing is off") && said.contains("(#642)"),
        "{said}"
    );
    assert!(world.gh_calls().is_empty(), "{:?}", world.gh_calls());
}

#[test]
fn the_scheduled_function_says_that_proposing_is_off_and_makes_no_gh_call() {
    let world = World::new();
    let ran = succeeds(world.usual(&["schedule", "run", "propose-experiments"]));
    let said = String::from_utf8(ran.stdout).unwrap();
    assert!(said.contains("proposing is off"), "{said}");
    let logged = logged(&world.at("state"), "friction.weighed_for_experiment");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(world.gh_calls().is_empty(), "{:?}", world.gh_calls());
}
