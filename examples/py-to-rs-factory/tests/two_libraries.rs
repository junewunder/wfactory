#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use py_to_rs_factory::{Recording, Ruling, Rulings, SETTINGS, Settings, Wants, short_source};
use serde_json::Value;
use support::fixtures::catalogue::CATALOGUE;
use support::fixtures::parcels::PARCELS;
use support::fixtures::{Library, Waived};
use support::{World, git};

const OWNERS_QUESTION: i64 = 7;
const NO_FUNCTION: &str = "0123456789ab";
const KILOS: &str = "parcels.weights:whole_kilos";
const LIGHT: &str = "parcels.weights:is_light";
const QUOTE: &str = "parcels.rates.quotes:quote_pence";

const PORTER: &str = r#"#!/bin/bash
set -eu
asked=$(sed -n 's/^Port the Python function `[^`]*` to Rust in \(.*\)\. Change no other file\..*/\1/p' "$WF_PROMPT_FILE")
cp .wf-gathered/original.md "@ROOT@/seen/${asked##*/}.md"
mkdir -p "${asked%/*}"
cp "@ROOT@/answers/${asked##*/}" "$asked"
eval "$WF_SUBMIT --outcome done --report 'wrote the port'"
"#;

fn file_of(original: &str) -> String {
    original.replace(':', ".")
}

fn world_of(library: &Library) -> World {
    let world = World::of(library);
    world.write_script("worker.sh", PORTER);
    let answers = world.root.join("answers");
    std::fs::create_dir(&answers).unwrap();
    for (original, code) in library.right {
        std::fs::write(answers.join(format!("{}.rs", file_of(original))), code).unwrap();
    }
    world
}

fn owner_waives(world: &World, waived: &[Waived]) {
    let settings = Settings::in_tree(&world.repo).unwrap();
    let sources = world.repo.join(settings.imported_from());
    let described = settings.bench().describe(&sources).unwrap();
    for Waived { name, words } in waived {
        let mut functions = described.functions.iter();
        let function = functions.find(|function| function.original() == *name);
        let mut rulings = Rulings::none(name);
        rulings.add(Ruling {
            question: OWNERS_QUESTION,
            source: function.map_or(String::from(NO_FUNCTION), |function| {
                short_source(&function.source)
            }),
            chose: String::from("No port"),
            words: String::from(*words),
            wants: Wants::Waived,
        });
        let written = rulings.written().unwrap();
        world.push(&format!("rulings/{}", file_of(name)), &written);
    }
}

fn ledger(world: &World) -> Vec<Value> {
    let output = world.command(&["--json", "ledger"]).output().unwrap();
    let derived: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    derived["lines"].as_array().unwrap().clone()
}

fn names_that_stand(lines: &[Value], standing: &str) -> Vec<String> {
    let mut names: Vec<String> = lines
        .iter()
        .filter(|line| line["raise"].is_null() && line["standing"] == standing)
        .map(|line| String::from(line["name"].as_str().unwrap()))
        .collect();
    names.sort();
    names
}

fn runs_to_a_ledger_with_no_open_line(library: &Library) -> (World, Vec<Value>) {
    let world = world_of(library);
    owner_waives(&world, library.waived);
    world.json(&["tracker", "add", "the library", "--kind", "library"]);
    for _ in 0..2 * library.right.len() + 4 {
        if world.unit()["unit"]["state"] == "done" {
            break;
        }
        world.lane();
        world.lander();
    }
    world.stands("done");
    let lines = ledger(&world);
    assert_eq!(names_that_stand(&lines, "open"), [""; 0]);
    assert!(lines.iter().all(|line| line["standing"] != "open"));
    let mut waived: Vec<&str> = library.waived.iter().map(|waived| waived.name).collect();
    waived.sort_unstable();
    assert_eq!(names_that_stand(&lines, "waived"), waived);
    for (original, code) in library.right {
        let port = format!("{}/{}.rs", library.ports, file_of(original));
        assert_eq!(world.landed(&port), *code, "{port}");
    }
    (world, lines)
}

#[test]
fn a_library_of_one_function_a_file_under_src_ends_with_no_open_line() {
    let (_world, lines) = runs_to_a_ledger_with_no_open_line(&CATALOGUE);
    let mut proven: Vec<&str> = CATALOGUE.right.iter().map(|(name, _)| *name).collect();
    proven.sort_unstable();
    assert_eq!(names_that_stand(&lines, "proven"), proven);
}

#[test]
fn a_package_at_the_root_whose_modules_import_each_other_ends_with_no_open_line() {
    let (world, lines) = runs_to_a_ledger_with_no_open_line(&PARCELS);
    let mut proven: Vec<&str> = PARCELS.right.iter().map(|(name, _)| *name).collect();
    proven.push("parcels:quote_pence");
    proven.sort_unstable();
    assert_eq!(names_that_stand(&lines, "proven"), proven);
    let mut raised: Vec<&str> = lines
        .iter()
        .filter(|line| line["standing"] == "proven")
        .filter_map(|line| line["raise"]["exception"].as_str())
        .collect();
    raised.sort_unstable();
    assert_eq!(raised.len(), 3, "{raised:?}");

    let recording = world.landed(&format!("recorded/{}", file_of(KILOS)));
    let recording = Recording::read(&recording).unwrap();
    let files: Vec<&str> = recording.files.keys().map(String::as_str).collect();
    assert_eq!(
        files,
        [
            "parcels/__init__.py",
            "parcels/rates/__init__.py",
            "parcels/rates/quotes.py",
            "parcels/weights.py"
        ]
    );
    assert_eq!(recording.drawn, 200);
    let told = world.seen(&format!("{}.rs.md", file_of(KILOS)));
    assert!(
        told.contains("`whole_kilos` in parcels/weights.py")
            && told.contains("- parcels/rates/quotes.py\n")
            && told.contains("- `grams`: Annotated[int, Ge(-3), Le(40000)]\n"),
        "{told}"
    );
}

#[test]
fn inputs_the_file_gives_anew_put_only_the_recordings_of_their_functions_out_of_date() {
    let world = world_of(&PARCELS);
    world.json(&["record", KILOS, LIGHT]);
    let stale = |world: &World| -> Vec<Value> {
        let output = world.command(&["--json", "stale"]).output().unwrap();
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let standings = |rows: &[Value]| -> Vec<(String, String)> {
        let text = |value: &Value| String::from(value.as_str().unwrap());
        rows.iter()
            .map(|row| (text(&row["original"]), text(&row["standing"])))
            .collect()
    };
    let light_and = |kilos: &str| {
        [(LIGHT, "current"), (KILOS, kilos)]
            .map(|(name, standing)| (String::from(name), String::from(standing)))
    };
    assert_eq!(standings(&stale(&world)), light_and("current"));

    let settings = world.repo.join(SETTINGS);
    let written = std::fs::read_to_string(&settings).unwrap();
    let narrowed = written.replacen("Le(40000)", "Le(9000)", 1);
    std::fs::write(&settings, narrowed).unwrap();
    let rows = stale(&world);
    assert_eq!(standings(&rows), light_and("out_of_date"));
    let reasons = rows[1]["reasons"].as_array().unwrap();
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert_eq!(reasons[0]["changed"], "inputs");
}

#[test]
fn only_the_package_the_file_names_is_read_from_a_repository_that_holds_other_python() {
    let world = World::of(&PARCELS);
    let copy = world.repo.join("copies/parcels");
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::write(copy.join("broken.py"), "def f(:\n").unwrap();
    let listed = world.json(&["functions"]).to_string();
    assert!(listed.contains("parcels.weights.whole_kilos"), "{listed}");
    assert!(
        !listed.contains("test_weights") && !listed.contains("copies"),
        "{listed}"
    );
    let rows = world.json(&["record", KILOS]);
    assert_eq!(rows[0]["original"], KILOS);
}

#[test]
fn a_file_with_a_field_missing_or_unknown_stops_every_command_and_program_with_its_name() {
    let world = world_of(&PARCELS);
    world.json(&["record", KILOS]);
    git(&world.repo, &["add", "-A"]);
    let written = std::fs::read_to_string(world.repo.join(SETTINGS)).unwrap();
    let library_at = ["--library-at", "HEAD", "--seed", "1", "--port", "port.rs"];
    let compare = [&["compare", KILOS], &library_at[..]].concat();
    for (broken, names) in [
        (written.replace("rounds = 2\n", ""), "rounds"),
        (format!("crate = \"parcels\"\n{written}"), "crate"),
        (
            written.replace(KILOS, "parcels.weights:kilos"),
            "parcels.weights:kilos",
        ),
        (written.replacen("grams = ", "ounces = ", 1), "ounces"),
    ] {
        world.push(SETTINGS, &broken);
        for command in [&["record", KILOS][..], &["stale"], &["ledger"], &compare] {
            let output = world.command(command).output().unwrap();
            assert!(!output.status.success(), "{command:?}: {output:?}");
            let said = String::from_utf8_lossy(&output.stderr);
            assert!(
                said.contains(SETTINGS) && said.contains(names),
                "{command:?} does not name {names}: {said}"
            );
        }
    }
    world.push(SETTINGS, &written.replace("rounds = 2\n", ""));
    world.add(QUOTE);
    let mut lane = world.command(&["lane", "--name", "t", "--once"]);
    let output = lane.output().unwrap();
    let said = format!("{output:?} {}", world.unit());
    assert!(said.contains(SETTINGS) && said.contains("rounds"), "{said}");
}
