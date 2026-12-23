#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs::File;

use support::{World, git, succeeds};
use wf::Value;

const WHY: &str = "Visitors leave before they find the door.";
const WORDS: &str = "  make it obvious  \n```\nopen --door  \n```\n \n";

fn world() -> World {
    let world = World::new();
    let github = "https://github.com/o/r.git";
    git(&world.repo(), &["remote", "set-url", "origin", github]);
    os::write_program(
        world.at("bin").join("gh"),
        include_str!("support/pieces_gh.py"),
    )
    .unwrap();
    std::fs::write(world.repo().join("words.md"), WORDS).unwrap();
    world
}

#[test]
fn the_owners_words_are_filed_unchanged_from_a_file_and_from_standard_input() {
    let world = world();
    let request = ["request", "--title", "Mark the door", "--why", WHY];
    let from_a_file = world.usual(&[&request[..], &["--from", "words.md"]].concat());
    let mut from_stdin = world.usual(&request);
    from_stdin.stdin(File::open(world.repo().join("words.md")).unwrap());
    for (command, named) in [
        (from_a_file, "Mark the door (#100)\n"),
        (from_stdin, "Mark the door (#101)\n"),
    ] {
        assert_eq!(String::from_utf8(succeeds(command).stdout).unwrap(), named);
    }
    let issues = std::fs::read(world.at("bin").join("issues")).unwrap();
    let issues: Vec<Value> = serde_json::from_slice(&issues).unwrap();
    assert_eq!(issues.len(), 2);
    for issue in issues {
        let body = issue["body"].as_str().unwrap();
        assert!(
            body.starts_with(&format!("{WHY}\n\n")) && body.ends_with(&format!("\n\n{WORDS}")),
            "{body:?}"
        );
    }

    let attach = ["request", "--attach", "101", "--to", "100"];
    for said in ["#101 is now", "#101 was already"] {
        let output = succeeds(world.usual(&attach));
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{said} a sub-issue of #100\n")
        );
    }
}

#[test]
fn a_request_without_a_reason_is_refused_before_any_gh_call() {
    let world = world();
    let output = world
        .usual(&["request", "--title", "Mark the door", "--from", "words.md"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains("--why"), "{said}");
    assert!(!world.at("bin").join("calls").exists());
}
