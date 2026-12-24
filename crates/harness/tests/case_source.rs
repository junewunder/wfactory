#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs;
use std::process::Output;

use serde_json::{Value, json};
use support::World;

const NO_ANSWER: i32 = 75;
const URL: &str = "https://example.test/o/r/issues/7";

fn comment(number: u32, body: &str) -> Value {
    json!({"author": "someone", "body": body, "url": format!("{URL}#issuecomment-{number}")})
}

fn issue(body: &str, comments: &[Value]) -> Value {
    json!({
        "number": 7,
        "title": "Greet",
        "body": body,
        "state": "OPEN",
        "url": URL,
        "labels": ["ready"],
        "comments": comments,
        "commentsLeftOut": 0,
    })
}

fn world() -> World {
    let world = World::new();
    let cases = world.repo().join("cases");
    fs::create_dir_all(&cases).unwrap();
    let base = "1".repeat(40);
    fs::write(
        cases.join("greet.toml"),
        format!("title = 'Greet the world'\nunit = 'issue:7'\ngoal = 'issue:7'\nattempt = 1\nbase = '{base}'\nsplit = 'held-out'\n"),
    )
    .unwrap();
    world
}

fn materialized(world: &World, issue: &Value) {
    let assignment = world.at("state/cases/greet/assignment");
    fs::create_dir_all(&assignment).unwrap();
    fs::write(assignment.join("assignment.json"), issue.to_string()).unwrap();
}

fn source(world: &World, later: &str, json: bool) -> Output {
    let path = world.at("later.json");
    fs::write(&path, later).unwrap();
    let flag: &[&str] = if json { &["--json"] } else { &[] };
    world
        .usual(flag)
        .args(["case", "source", "greet", "--later"])
        .arg(path)
        .output()
        .unwrap()
}

#[test]
fn case_source_says_what_changed_since_the_take_and_prints_none_of_the_texts() {
    let world = world();
    let gathered = issue(
        "quartz",
        &[
            comment(1, "cobalt"),
            comment(2, "cobalt"),
            comment(3, "cobalt"),
        ],
    );
    materialized(&world, &gathered);
    let later = issue(
        "sapphire",
        &[
            comment(1, "cobalt"),
            comment(3, "sapphire"),
            comment(4, "sapphire"),
        ],
    )
    .to_string();

    let ran = source(&world, &later, false);
    assert!(ran.status.success(), "{ran:?}");
    let words = String::from_utf8(ran.stdout).unwrap();
    for part in [
        "# Greet the world (greet)\n".to_owned(),
        "## title\nsame\n".to_owned(),
        "## body\nedited\n".to_owned(),
        "## state\nsame: OPEN\n".to_owned(),
        "## labels\nsame\n".to_owned(),
        format!("- {URL}#issuecomment-1: same\n"),
        format!("- {URL}#issuecomment-2: deleted since\n"),
        format!("- {URL}#issuecomment-3: edited\n"),
        format!("- {URL}#issuecomment-4: added since\n"),
    ] {
        assert!(words.contains(&part), "{part}: {words}");
    }
    for text in ["quartz", "cobalt", "sapphire"] {
        assert!(!words.contains(text), "{text}: {words}");
    }

    let ran = source(&world, &later, true);
    let said: Value = serde_json::from_slice(&ran.stdout).unwrap();
    assert_eq!(said["issue"]["answer"], "compared");
    assert_eq!(said["issue"]["body"], "edited");
    assert_eq!(said["issue"]["comments"][1]["since"], "deleted");
}

#[test]
fn what_a_case_also_tells_is_no_edit_of_the_issue() {
    let world = world();
    let file = world.repo().join("cases/greet.toml");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("{text}also_told = 'Call it hail.'\n")).unwrap();
    let told = "quartz\n\n## What the tests of this work look for\n\nCall it hail.\n";
    materialized(&world, &issue(told, &[]));
    for (body, says) in [("quartz\n", "same"), ("sapphire", "edited")] {
        let ran = source(&world, &issue(body, &[]).to_string(), true);
        let said: Value = serde_json::from_slice(&ran.stdout).unwrap();
        assert_eq!(said["issue"]["body"], says, "{ran:?}");
    }
}

#[test]
fn a_later_file_that_is_missing_no_json_or_of_another_issue_gives_unknown() {
    let world = world();
    let gathered = issue("quartz", &[]);
    materialized(&world, &gathered);
    let mut another = gathered;
    another["number"] = json!(8);
    for (later, why) in [
        (another.to_string(), "another issue: number 8"),
        ("Not Found".to_owned(), "it is no reading"),
    ] {
        let ran = source(&world, &later, true);
        assert_eq!(ran.status.code(), Some(NO_ANSWER), "{ran:?}");
        let said: Value = serde_json::from_slice(&ran.stdout).unwrap();
        assert_eq!(said["issue"]["answer"], "unknown");
        let reason = said["issue"]["reason"].as_str().unwrap();
        assert!(reason.contains(why), "{reason}");
    }
    let ran = world
        .usual(&["case", "source", "greet", "--later", "not-there.json"])
        .output()
        .unwrap();
    assert_eq!(ran.status.code(), Some(NO_ANSWER), "{ran:?}");
    let words = String::from_utf8(ran.stdout).unwrap();
    assert!(
        words.contains("unknown: cannot read an issue in not-there.json"),
        "{words}"
    );
}

#[test]
fn a_case_with_no_gathered_issue_is_refused_and_nothing_of_the_later_reading_is_printed() {
    let world = world();
    let later = issue("sapphire", &[comment(4, "sapphire")]).to_string();
    let refused = |why: &str| {
        let ran = source(&world, &later, false);
        assert!(!ran.status.success(), "{ran:?}");
        assert!(ran.stdout.is_empty(), "{ran:?}");
        let said = String::from_utf8(ran.stderr).unwrap();
        assert!(
            said.contains("Greet the world (greet)") && said.contains(why),
            "{said}"
        );
        for part in ["sapphire", "issuecomment-4", "OPEN", URL] {
            assert!(!said.contains(part), "{part}: {said}");
        }
    };
    refused("it is not materialized");
    fs::create_dir_all(world.at("state/cases/greet/assignment")).unwrap();
    refused("holds no gathered assignment.json");
}
