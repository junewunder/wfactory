#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use py_to_rs_factory::{Bench, Recording, SETTINGS, written_input};
use serde_json::{Value, json};
use support::fixtures::catalogue::FUNCTIONS;
use support::fixtures::parcels::PARCELS;
use support::{
    ONE_MORE_PAGE, PAGE_COUNT, PAGES, PORT, RECORDING, RULED, RULINGS, SOURCE, World, forged, git,
    right,
};

const TEXT_KEY: &str = "catalogue.text_key:text_key";
const TEXT_KEY_PORT: &str = "ports/catalogue.text_key.text_key.rs";
const FILLED: &str = "(items + per_page - 1)";
const REWRITTEN: &str = "(per_page + items - 1) // per_page";
const LAST_LINE: &str = "Ok(toward_zero)\n";

fn ported() -> World {
    let world = World::unrecorded();
    for function in &FUNCTIONS {
        if !["page_count", "text_key"].contains(&function.name) {
            let file = format!("src/catalogue/{}.py", function.name);
            std::fs::remove_file(world.repo.join(file)).unwrap();
        }
    }
    for (function, seed) in [(PAGE_COUNT, "5"), (TEXT_KEY, "1")] {
        let drawn = ["--seed", seed, "--cases", "40"];
        world.json(&[&["record", function], &drawn[..]].concat());
    }
    let text_key = FUNCTIONS
        .iter()
        .find(|known| known.name == "text_key")
        .unwrap();
    let text_key = text_key.ports.as_ref().unwrap().right[0].code;
    world.push(PORT, right());
    world.push(TEXT_KEY_PORT, text_key);
    world
}

fn change(world: &World, path: &str, text: &str) {
    git(&world.repo, &["pull", "-q", "--rebase", "origin", "main"]);
    world.push(path, text);
}

fn change_answers(world: &World, from: &str, to: &str) {
    let source = world.landed(SOURCE);
    assert!(source.contains(from), "{source}");
    change(world, SOURCE, &source.replace(from, to));
}

fn look(world: &World) -> String {
    World::worked(world.command(&["schedule", "run", "port-again"]))
}

fn units(world: &World) -> Vec<(String, String)> {
    let listed = world.json(&["tracker", "list"]);
    let text = |unit: &Value, field: &str| unit[field].as_str().unwrap().to_owned();
    let mut units: Vec<(i64, String, String)> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|unit| {
            let id = unit["id"].as_i64().unwrap();
            (id, text(unit, "title"), text(unit, "state"))
        })
        .collect();
    units.sort();
    units
        .into_iter()
        .map(|(_, title, state)| (title, state))
        .collect()
}

#[track_caller]
fn stand(world: &World, wanted: &[(&str, &str)]) {
    let units = units(world);
    let units: Vec<(&str, &str)> = units.iter().map(|(a, b)| (&**a, &**b)).collect();
    assert_eq!(units, wanted);
}

const RECORDED_AGAIN: &str = "Record catalogue.page_count:page_count again";
const PORTED_AGAIN: &str = "Port catalogue.page_count:page_count again";

fn record_again(world: &World) {
    look(world);
    world.lane();
    world.lander();
}

fn standing(world: &World, name: &str) -> Value {
    let output = world.command(&["--json", "ledger"]).output().unwrap();
    let ledger: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut lines = ledger["lines"].as_array().unwrap().iter();
    let line = lines.find(|line| line["name"] == name).unwrap();
    line["standing"].clone()
}

fn ports_landed(world: &World) -> Vec<String> {
    let log = ["log", "--format=%H", "main", "--", PORT];
    git(&world.origin, &log)
        .lines()
        .map(|commit| git(&world.origin, &["show", &format!("{commit}:{PORT}")]))
        .collect()
}

#[test]
fn a_rewrite_that_keeps_its_answers_lands_a_new_header_and_starts_no_session() {
    let world = ported();
    look(&world);
    stand(&world, &[]);
    let before = Recording::read(&world.landed(RECORDING)).unwrap();

    let rewritten = "filled = items + per_page - 1\n    return filled // per_page";
    change_answers(&world, &format!("return {PAGES}"), rewritten);
    assert_eq!(standing(&world, PAGE_COUNT), "open");
    look(&world);
    look(&world);
    stand(&world, &[(RECORDED_AGAIN, "queued")]);
    world.lane();
    world.lander();

    let after = Recording::read(&world.landed(RECORDING)).unwrap();
    assert_ne!(after.files, before.files);
    assert_eq!(
        after.cases, before.cases,
        "drawn from the seed of the first"
    );
    look(&world);
    stand(&world, &[(RECORDED_AGAIN, "done")]);
    assert_eq!(world.sessions(), 0);
    assert_eq!(standing(&world, PAGE_COUNT), "proven");
}

#[test]
fn a_change_that_is_taken_back_and_made_again_is_recorded_each_time() {
    let world = ported();
    let first = world.landed(RECORDING);
    change_answers(&world, PAGES, REWRITTEN);
    record_again(&world);
    let second = world.landed(RECORDING);
    assert_ne!(second, first);
    change_answers(&world, REWRITTEN, PAGES);
    record_again(&world);
    assert_eq!(world.landed(RECORDING), first, "the first state again");

    change_answers(&world, PAGES, REWRITTEN);
    record_again(&world);
    stand(&world, &[(RECORDED_AGAIN, "done"); 3]);
    assert_eq!(world.landed(RECORDING), second);
    assert_eq!(standing(&world, PAGE_COUNT), "proven");
}

#[test]
fn a_change_that_was_away_while_its_unit_ran_is_recorded_when_it_returns() {
    let world = ported();
    change_answers(&world, PAGES, REWRITTEN);
    look(&world);
    change_answers(&world, REWRITTEN, PAGES);
    world.lane();
    stand(&world, &[(RECORDED_AGAIN, "done")]);

    change_answers(&world, PAGES, REWRITTEN);
    look(&world);
    stand(
        &world,
        &[(RECORDED_AGAIN, "done"), (RECORDED_AGAIN, "queued")],
    );
}

#[test]
fn one_changed_answer_files_one_port_told_the_input_and_both_answers_and_no_other() {
    let world = ported();
    let recording = Recording::read(&world.landed(RECORDING)).unwrap();
    let case = recording
        .cases
        .iter()
        .find(|case| case.answer.starts_with("whole "))
        .unwrap();
    let input = written_input(&case.input);
    let (items, per_page) = input.split_once('\t').unwrap();
    let digits = |whole: &str| whole.strip_prefix("whole ").unwrap().to_owned();
    let (items, per_page) = (digits(items), digits(per_page));
    let odd = format!("77 if (items, per_page) == ({items}, {per_page}) else {PAGES}");
    change_answers(&world, PAGES, &odd);

    record_again(&world);
    stand(&world, &[(RECORDED_AGAIN, "done")]);
    assert_eq!(standing(&world, PAGE_COUNT), "open");
    look(&world);
    look(&world);
    stand(
        &world,
        &[(RECORDED_AGAIN, "done"), (PORTED_AGAIN, "queued")],
    );

    let start = "    if per_page == 0 {";
    let also = format!("    if (items, per_page) == ({items}, {per_page}) {{ return Ok(77); }}\n");
    let port = right().replace(start, &format!("{also}{start}"));
    world.round(1, &[(PORT, &port)]);
    world.lane();
    let told = world.seen("1");
    let answers = format!(
        "  input:  {input}\n  before: {}\n  now:    whole 77",
        case.answer
    );
    assert!(told.contains(&answers), "{told}");
    assert_eq!(told.matches("  before: ").count(), 1, "{told}");
    look(&world);
    assert_eq!(units(&world).len(), 2, "the port waits to land");
    world.lander();

    look(&world);
    stand(&world, &[(RECORDED_AGAIN, "done"), (PORTED_AGAIN, "done")]);
    assert_eq!(world.sessions(), 1);
    for function in [PAGE_COUNT, TEXT_KEY] {
        assert_eq!(standing(&world, function), "proven");
    }
}

#[test]
fn a_port_of_older_answers_does_not_land_and_the_next_is_told_what_changed_since_the_landed_one() {
    let world = ported();
    let first = Recording::read(&world.landed(RECORDING)).unwrap();
    change_answers(&world, PAGES, ONE_MORE_PAGE);
    record_again(&world);
    look(&world);
    let older = right().replace(LAST_LINE, "Ok(toward_zero + 1)\n");
    let older = older.replace("Ok(toward_zero - 1)", "Ok(toward_zero)");
    world.round(1, &[(PORT, &older)]);
    world.lane();
    stand(
        &world,
        &[(RECORDED_AGAIN, "done"), (PORTED_AGAIN, "ready_to_land")],
    );

    change_answers(&world, ONE_MORE_PAGE, "items // per_page");
    for _ in 0..3 {
        world.lander();
    }
    record_again(&world);
    look(&world);
    let (record, port) = (RECORDED_AGAIN, PORTED_AGAIN);
    let filed = [
        (record, "done"),
        (port, "stuck"),
        (record, "done"),
        (port, "queued"),
    ];
    stand(&world, &filed);

    let newer = right().replace("items + per_page - 1", "items");
    world.round(2, &[(PORT, &newer)]);
    world.lane();
    world.lander();
    assert_eq!(ports_landed(&world), [newer, right().to_owned()]);
    let now = Recording::read(&world.landed(RECORDING)).unwrap();
    let (before, after) = first
        .cases
        .iter()
        .zip(&now.cases)
        .find(|(before, after)| before.answer != after.answer)
        .unwrap();
    let answers = format!("  before: {}\n  now:    {}\n", before.answer, after.answer);
    let told = world.seen("2");
    assert!(told.contains(&answers), "{told}");
}

#[test]
fn a_queued_port_is_filed_once_ends_if_the_library_changes_back_and_is_filed_anew_if_it_returns() {
    let world = ported();
    change_answers(&world, PAGES, ONE_MORE_PAGE);
    record_again(&world);
    look(&world);
    world.json(&["tracker", "label", "2", "+later"]);
    change_answers(&world, ONE_MORE_PAGE, PAGES);
    look(&world);
    let (record, port) = (RECORDED_AGAIN, PORTED_AGAIN);
    let waiting = [(record, "done"), (port, "queued"), (record, "queued")];
    stand(&world, &waiting);
    world.once(&["lane", "--name", "t", "--not", "later"]);
    world.lander();
    look(&world);
    world.lane();
    let ended = [(record, "done"), (port, "done"), (record, "done")];
    stand(&world, &ended);

    let returned = format!("{ONE_MORE_PAGE}  # as before");
    change_answers(&world, PAGES, &returned);
    record_again(&world);
    look(&world);
    let again = [(record, "done"), (port, "queued")];
    stand(&world, &[&ended[..], &again].concat());
    assert_eq!(world.sessions(), 0);

    world.json(&["tracker", "drop", "5", "--note", "not now"]);
    change_answers(&world, "  # as before", "");
    record_again(&world);
    look(&world);
    let dropped = [(record, "done"), (port, "dropped"), (record, "done")];
    stand(&world, &[&ended[..], &dropped].concat());
}

#[test]
fn a_port_ended_by_a_waiver_is_filed_again_once_the_waiver_is_taken_out() {
    let world = ported();
    change_answers(&world, PAGES, ONE_MORE_PAGE);
    record_again(&world);
    look(&world);
    let library = Bench::default().describe(&world.repo.join("src")).unwrap();
    let function = library.function("catalogue.page_count", "page_count");
    let source = &function.unwrap().source[..12];
    let input = world.odd_input();
    let ruled = forged(&input, RULED).replace("0123456789ab", source);
    let mut waived: Value = serde_json::from_str(&ruled).unwrap();
    waived["rulings"][0]["wants"] = json!("waived");
    change(&world, RULINGS, &waived.to_string());
    world.lane();
    let ended = [(RECORDED_AGAIN, "done"), (PORTED_AGAIN, "done")];
    stand(&world, &ended);
    look(&world);
    stand(&world, &ended);

    git(&world.repo, &["rm", "-q", RULINGS]);
    world.push("README", "page_count needs a port after all");
    look(&world);
    stand(&world, &[&ended[..], &[(PORTED_AGAIN, "queued")]].concat());
}

#[test]
fn a_port_whose_original_was_deleted_is_listed_as_having_none_and_stays() {
    let world = ported();
    git(&world.repo, &["rm", "-q", SOURCE]);
    world.push("README", "the shop no longer counts pages");
    let said = look(&world);
    assert!(
        said.contains(&format!("{PAGE_COUNT}: it is gone from the library")),
        "{said}"
    );
    stand(&world, &[]);
    assert_eq!(standing(&world, PAGE_COUNT), "no_original");
    let output = world.command(&["ledger"]).output().unwrap();
    assert!(output.status.success(), "nothing is left to port");
    let said = String::from_utf8(output.stdout).unwrap();
    let line = format!("no original: {PAGE_COUNT}: ");
    assert!(said.contains(&line) && said.contains(PORT), "{said}");
    assert!(said.trim_end().ends_with("1 proven, 1 without an original"));
    assert_eq!(world.landed(PORT), right());
}

#[test]
fn what_could_not_be_recorded_or_was_dropped_is_not_filed_again_until_the_library_changes() {
    let world = ported();
    let typed = "items: int";
    change_answers(&world, typed, "items");
    record_again(&world);
    look(&world);
    stand(&world, &[(RECORDED_AGAIN, "done")]);

    let source = world.landed(SOURCE);
    let source = source.replace("(items,", "(items: int,");
    change(&world, SOURCE, &source.replace(FILLED, "items"));
    look(&world);
    world.json(&["tracker", "drop", "2", "--note", "not now"]);
    look(&world);
    stand(
        &world,
        &[(RECORDED_AGAIN, "done"), (RECORDED_AGAIN, "dropped")],
    );
}

#[test]
fn a_library_with_another_layout_is_recorded_again_from_the_inputs_and_folders_its_file_names() {
    let (kilos, light) = ("parcels.weights:whole_kilos", "parcels.weights:is_light");
    let world = World::of(&PARCELS);
    world.json(&["record", kilos, light]);
    let port_of = |original: &str| {
        let (_, code) = PARCELS
            .right
            .iter()
            .find(|(name, _)| *name == original)
            .unwrap();
        (
            format!("{}/{}.rs", PARCELS.ports, original.replace(':', ".")),
            *code,
        )
    };
    for (path, code) in [kilos, light].map(port_of) {
        world.push(&path, code);
    }
    world.push(&format!("{}/mod.rs", PARCELS.ports), "// no port\n");
    look(&world);
    stand(&world, &[]);

    let wide = world.landed(SETTINGS);
    let narrow = wide.replacen("Le(40000)", "Le(9000)", 1);
    let (record, port) = (
        "Record parcels.weights:whole_kilos again",
        "Port parcels.weights:whole_kilos again",
    );
    change(&world, SETTINGS, &narrow);
    look(&world);
    change(&world, SETTINGS, &wide);
    world.lane();
    stand(&world, &[(record, "done")]);
    change(&world, SETTINGS, &narrow);
    record_again(&world);
    stand(&world, &[(record, "done"); 2]);
    let recorded = world.landed("recorded/parcels.weights.whole_kilos");
    let recorded = Recording::read(&recorded).unwrap();
    assert_eq!(recorded.inputs["grams"], "Annotated[int, Ge(-3), Le(9000)]");
    assert_eq!(recorded.drawn, 200);

    look(&world);
    world.lane();
    stand(
        &world,
        &[(record, "done"), (record, "done"), (port, "done")],
    );
    assert_eq!(world.sessions(), 0, "the landed port still passes");
    assert_eq!(standing(&world, kilos), "proven");

    let source = "parcels/weights.py";
    let written = world.landed(source);
    let (kept, _) = written.split_once("\n\ndef is_light").unwrap();
    change(&world, source, kept);
    let said = look(&world);
    assert!(said.contains(&format!("{light}: it is gone")), "{said}");
    assert_eq!(standing(&world, light), "no_original");
    let ledger = world.command(&["ledger"]).output().unwrap();
    let ledger = String::from_utf8(ledger.stdout).unwrap();
    assert!(
        ledger.contains("rust/ported/parcels.weights.is_light.rs"),
        "{ledger}"
    );
    assert!(
        ledger.trim_end().ends_with(", 1 without an original"),
        "{ledger}"
    );
}
