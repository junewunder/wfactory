#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::{World, git};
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
