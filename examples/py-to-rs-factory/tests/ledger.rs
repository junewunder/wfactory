#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use py_to_rs_factory::Recording;
use serde_json::{Value, json};
use support::fixtures::catalogue::FUNCTIONS;
use support::{
    BUILDS_NO_PORT, FOUND, OWNERS_WORDS, PAGE_COUNT, PORT, RECORDING, RULINGS, SOURCE, World, git,
    right, table_of, wrong,
};

const SHELVES: &str = "catalogue.shelf:shelves";
const LARGEST: &str = "catalogue.shelf:LARGEST";
const CHECKED: &str = "catalogue.shelf:_checked";

const SHELF: &str = r#"LARGEST = 987654321


def _checked(count):
    if count < 0:
        raise LookupError(count)
    return count


def shelves(count: int) -> int:
    if count == LARGEST:
        raise OverflowError(count)
    try:
        if count >= 0:
            raise ValueError(count)
    except ValueError:
        return count + 1
    return _checked(count)
"#;

const SHELVES_PORT: &str = r#"pub fn shelves(count: i128) -> Result<i128, &'static str> {
    match count {
        987654321 => Err("OverflowError"),
        ..0 => Err("LookupError"),
        _ => Ok(count + 1),
    }
}
"#;

fn with_only(kept: &[&str]) -> World {
    let world = World::unrecorded();
    for function in &FUNCTIONS {
        if !kept.contains(&function.name) {
            let file = format!("src/catalogue/{}.py", function.name);
            std::fs::remove_file(world.repo.join(file)).unwrap();
        }
    }
    git(&world.repo, &["add", "-A"]);
    world
}

fn ported() -> World {
    let world = with_only(&["page_count"]);
    world.record_and_push(PAGE_COUNT);
    world.push(PORT, right());
    world
}

fn waived(function: &str) -> String {
    let ruling = json!({
        "question": 1,
        "source": "0123456789ab",
        "chose": "No port",
        "words": OWNERS_WORDS,
        "wants": "waived",
    });
    json!({"function": function, "rulings": [ruling]}).to_string()
}

fn ledger_of(mut command: std::process::Command) -> Vec<Value> {
    let output = command.output().unwrap();
    let derived: Value = serde_json::from_slice(&output.stdout).unwrap();
    let lines = derived["lines"].as_array().unwrap().clone();
    let is_open = lines.iter().any(|line| line["standing"] == "open");
    assert_eq!(output.status.code(), Some(i32::from(is_open)), "{output:?}");
    lines
}

fn ledger(world: &World) -> Vec<Value> {
    ledger_of(world.command(&["--json", "ledger"]))
}

#[track_caller]
fn stands<'a>(lines: &'a [Value], name: &str, raise: Option<&str>, standing: &str) -> &'a Value {
    let found = lines
        .iter()
        .find(|line| line["name"] == name && line["raise"]["exception"].as_str() == raise);
    let line = found.unwrap_or_else(|| panic!("no line of {name} {raise:?}: {lines:?}"));
    assert_eq!(line["standing"], standing, "{line}");
    line
}

#[track_caller]
fn is_open_because(world: &World, why: &str) {
    let lines = ledger(world);
    let line = stands(&lines, PAGE_COUNT, None, "open");
    assert!(line["why"].as_str().unwrap().contains(why), "{line}");
}

#[test]
fn a_raise_is_proven_only_when_a_recorded_input_reached_it_and_is_open_with_its_line_otherwise() {
    let world = with_only(&[]);
    let init = "src/catalogue/__init__.py";
    std::fs::write(
        world.repo.join(init),
        "from catalogue.shelf import shelves\n",
    )
    .unwrap();
    std::fs::write(world.repo.join("src/catalogue/shelf.py"), SHELF).unwrap();
    world.record_and_push(SHELVES);
    let lines = ledger(&world);
    stands(&lines, SHELVES, None, "open");
    let within = stands(&lines, SHELVES, Some("ValueError"), "open");
    assert_eq!(within["why"], "the name it stands in is open");
    stands(&lines, CHECKED, Some("LookupError"), "open");
    stands(&lines, "catalogue:shelves", None, "open");

    world.push("ports/catalogue.shelf.shelves.rs", SHELVES_PORT);
    let lines = ledger(&world);
    assert_eq!(lines.len(), 6, "{lines:?}");
    stands(&lines, SHELVES, None, "proven");
    stands(&lines, "catalogue:shelves", None, "proven");
    stands(&lines, SHELVES, Some("ValueError"), "proven");
    stands(&lines, CHECKED, Some("LookupError"), "proven");
    let missed = stands(&lines, SHELVES, Some("OverflowError"), "open");
    assert_eq!(
        (&missed["line"], &missed["why"]),
        (&json!(12), &json!("no recorded input reached it"))
    );
    let value = stands(&lines, LARGEST, None, "open");
    assert_eq!(value["line"], 1);
    let said = world.command(&["ledger"]).output().unwrap().stdout;
    let said = String::from_utf8(said).unwrap();
    let named =
        format!("open: {SHELVES} raises OverflowError at line 12: no recorded input reached it\n");
    assert!(said.contains(&named), "{said}");

    world.push("rulings/catalogue.shelf.LARGEST", &waived(LARGEST));
    world.push("rulings/catalogue.shelf.shelves", &waived(SHELVES));
    let lines = ledger(&world);
    let value = stands(&lines, LARGEST, None, "waived");
    assert_eq!(value["needs_confirmation"], false);
    let function = stands(&lines, SHELVES, None, "waived");
    assert_eq!(
        (&function["words"], &function["needs_confirmation"]),
        (&json!(OWNERS_WORDS), &json!(true))
    );
    stands(&lines, SHELVES, Some("OverflowError"), "waived");
    stands(&lines, CHECKED, Some("LookupError"), "open");
}

#[test]
fn a_port_that_passed_when_it_landed_and_fails_at_the_tip_is_open() {
    let world = ported();
    stands(&ledger(&world), PAGE_COUNT, None, "proven");

    world.push(PORT, wrong("divides toward zero"));
    is_open_because(&world, "its port is wrong on ");

    let by_heart = table_of(&world.landed(RECORDING));
    world.push(PORT, &by_heart);
    is_open_because(&world, "it answers whole -77, and ");

    world.push(PORT, &by_heart.replace("_ => Ok(-77)", "_ => Ok("));
    is_open_because(&world, "its port does not compile: error");
}

#[test]
fn a_check_that_gives_no_verdict_leaves_its_line_open() {
    let world = ported();
    let path = world.with_rustc(BUILDS_NO_PORT);
    let mut command = world.command(&["--json", "ledger"]);
    command.env("PATH", path);
    let lines = ledger_of(command);
    let line = stands(&lines, PAGE_COUNT, None, "open");
    let why = line["why"].as_str().unwrap();
    assert!(why.starts_with("no verdict: rustc did not finish"), "{why}");

    world.push(FOUND, "not a case\n");
    is_open_because(&world, "is not an input and its answer");
    world.push(FOUND, "");
    world.push(RULINGS, "not a ruling");
    is_open_because(&world, "cannot be used");
    git(&world.repo, &["rm", "-q", RULINGS]);

    let recorded = world.landed(RECORDING);
    let mut otherwise = Recording::read(&recorded).unwrap();
    otherwise.cases[0].answer = String::from("whole 123456");
    world.push(RECORDING, &otherwise.written());
    is_open_because(
        &world,
        "no verdict: the original no longer answers as recorded on 1 recorded inputs, as on ",
    );

    world.push(RECORDING, &recorded);
    stands(&ledger(&world), PAGE_COUNT, None, "proven");
    let source = std::fs::read_to_string(world.repo.join(SOURCE)).unwrap();
    world.push(SOURCE, &format!("{source}\n"));
    is_open_because(&world, "it has no current recording: ");
}

#[test]
fn a_commit_without_the_library_gives_no_ledger_and_exits_75() {
    let world = with_only(&[]);
    git(&world.repo, &["rm", "-rq", "src"]);
    world.push("README", "nothing to port");
    let output = world.command(&["ledger"]).output().unwrap();
    assert_eq!(output.status.code(), Some(75), "{output:?}");
}
