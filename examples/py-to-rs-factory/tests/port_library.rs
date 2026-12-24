#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../fixtures/mod.rs"]
mod fixtures;

use fixtures::catalogue::FUNCTIONS;
use fixtures::seed;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use py_to_rs_factory::{Bench, Ruling, Rulings, Wants, short_source};
use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_py-to-rs-factory");
const PAGE_COUNT: &str = "catalogue.page_count:page_count";
const PRICE_EACH: &str = "catalogue.price_each:price_each";
const COST_PER_PAGE: &str = "catalogue.cost_per_page:cost_per_page";
const TEXT_KEY: &str = "catalogue.text_key:text_key";
const DAYS_SINCE: &str = "catalogue.days_since:days_since";
const PARENT: usize = 1;
const A_LANE_HAS_LOOKED: Duration = Duration::from_secs(2);
const LOOK: Duration = Duration::from_millis(50);
const LOOKS_FOR_A_LANES_END: u32 = 6000;
const FILLED: &str = "items + per_page - 1";

const WORKER: &str = concat!(
    r#"#!/bin/bash
set -eu
named=$(sed -n 's/^Port the Python function `\([^`]*\)`.*/\1/p' "$WF_PROMPT_FILE")
cp "$WF_PROMPT_FILE" "@ROOT@/prompt $named"
echo "$named" >> '@ROOT@/asked'
"#,
    test_services::wait_in_sh!(until r#"[ ! -e "@ROOT@/hold $named" ] || [ ! -d '@ROOT@' ]"#, "the test to let the worker go on"),
    r#"
mkdir -p ports
cp "@ROOT@/answers/${named/:/.}.rs" ports/
eval "$WF_SUBMIT --outcome done --report 'wrote the port'"
"#
);

const HELD_PYTHON: &str = concat!(
    r#"#!/bin/bash
if [ -e '@ROOT@/hold python' ]; then touch '@ROOT@/python held'; fi
"#,
    test_services::wait_in_sh!(until "[ ! -e '@ROOT@/hold python' ] || [ ! -d '@ROOT@' ]", "the test to let python go on"),
    r#"
PATH='@PATH@' exec python3 "$@"
"#
);

struct Lane {
    name: String,
    process: Child,
}

impl Drop for Lane {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    origin: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=synthetic", "-c", "user.email=s@localhost"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn name_of(function: &str) -> &str {
    function.rsplit_once(':').unwrap().1
}

fn right(function: &str) -> &'static str {
    let named = const { &FUNCTIONS }
        .iter()
        .find(|known| known.name == name_of(function))
        .unwrap();
    named.ports.as_ref().unwrap().right[0].code
}

fn port_of(function: &str) -> String {
    format!("ports/{}.rs", function.replace(':', "."))
}

fn source_of(function: &str) -> String {
    format!("src/catalogue/{}.py", name_of(function))
}

impl World {
    fn of(functions: &[&str], more: &[(&str, &str)]) -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let seeded = seed(&root.join("world")).unwrap();
        std::fs::create_dir(root.join("answers")).unwrap();
        std::fs::create_dir(root.join("bin")).unwrap();
        let world = World {
            _dir: dir,
            root,
            repo: seeded.repo,
            origin: seeded.origin,
        };
        world.write_script("worker.sh", WORKER);
        world.write_script("bin/python3", HELD_PYTHON);
        for known in &FUNCTIONS {
            if !functions.iter().any(|kept| name_of(kept) == known.name) {
                let path = format!("src/catalogue/{}.py", known.name);
                std::fs::remove_file(world.repo.join(path)).unwrap();
            }
        }
        for (path, text) in more {
            std::fs::write(world.repo.join(path), text).unwrap();
        }
        for function in functions {
            world.answer(function, right(function));
        }
        world.push("the library of this test");
        world.json(&["tracker", "add", "the library", "--kind", "library"]);
        world
    }

    fn answer(&self, function: &str, code: &str) {
        let file = format!("answers/{}.rs", function.replace(':', "."));
        std::fs::write(self.root.join(file), code).unwrap();
    }

    fn push(&self, message: &str) {
        git(&self.repo, &["add", "-A"]);
        git(&self.repo, &["commit", "-q", "-m", message]);
        git(&self.repo, &["pull", "-q", "--rebase", "origin", "main"]);
        git(&self.repo, &["push", "-q", "origin", "HEAD:main"]);
    }

    fn stop_rounding_up(&self) {
        git(&self.repo, &["pull", "-q", "--rebase", "origin", "main"]);
        let path = self.repo.join(source_of(PAGE_COUNT));
        let source = std::fs::read_to_string(&path).unwrap();
        let changed = source.replace(&format!("({FILLED})"), "items");
        assert_ne!(changed, source);
        std::fs::write(path, changed).unwrap();
        self.answer(PAGE_COUNT, &right(PAGE_COUNT).replace(FILLED, "items"));
    }

    fn waive(&self, function: &str, words: &str) {
        let library = Bench::default().describe(&self.repo.join("src")).unwrap();
        let described = library
            .functions
            .iter()
            .find(|described| described.original() == function)
            .unwrap();
        let mut rulings = Rulings::none(function);
        rulings.add(Ruling {
            question: 7,
            source: short_source(&described.source),
            chose: String::from("No port"),
            words: String::from(words),
            wants: Wants::Waived,
        });
        let folder = self.repo.join("rulings");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(function.replace(':', "."));
        std::fs::write(file, rulings.written().unwrap()).unwrap();
        self.push("the owner waived a function");
    }

    fn write_script(&self, name: &str, script: &str) {
        let script = script
            .replace("@ROOT@", self.root.to_str().unwrap())
            .replace("@PATH@", &std::env::var("PATH").unwrap());
        os::write_program(self.root.join(name), script).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap();
        let mut command = command_in_world(FACTORY, &self.root);
        command
            .args(args)
            .current_dir(&self.repo)
            .env_remove("WF_STATE_DIR")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .env("PATH", format!("{}/bin:{path}", self.root.display()))
            .env("WF_USAGE_FILE", self.root.join("usage.json"))
            .env("WF_GITHUB_FILE", self.root.join("github.json"))
            .env("PY_TO_RS_FACTORY_POLL_MS", "100")
            .env("PY_TO_RS_FACTORY_CHECKS_RUN_AGAIN", "0")
            .env("PY_TO_RS_FACTORY_WORKER", self.root.join("worker.sh"));
        command
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.command(&[&["--json"], args].concat()).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn once(&self, args: &[&str]) {
        let output = self.command(&[args, &["--once"]].concat()).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    fn lane(&self) {
        self.once(&["lane", "--name", "t"]);
    }

    fn look_for_what_changed(&self) {
        let args = ["schedule", "run", "port-again"];
        let output = self.command(&args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn lander(&self) {
        self.once(&["lander"]);
    }

    fn start_a_lane(&self, name: &str) -> Lane {
        let process = self
            .command(&["lane", "--name", name, "--once"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Lane {
            name: String::from(name),
            process,
        }
    }

    #[track_caller]
    fn ends_once(&self, mut lane: Lane, what: &str) {
        for _ in 0..LOOKS_FOR_A_LANES_END {
            if let Some(ended) = lane.process.try_wait().unwrap() {
                assert!(ended.success(), "lane {} ended with {ended}", lane.name);
                return;
            }
            std::thread::sleep(LOOK);
        }
        panic!(
            "lane {} waited in vain until {what}: asked {:?}, units {}",
            lane.name,
            self.asked(),
            Value::from(self.units())
        );
    }

    fn hold(&self, what: &str) {
        std::fs::write(self.root.join(format!("hold {what}")), "").unwrap();
    }

    fn let_go(&self, what: &str) {
        std::fs::remove_file(self.root.join(format!("hold {what}"))).unwrap();
    }

    #[track_caller]
    fn until(&self, what: &str, holds: impl Fn() -> bool) {
        for _ in 0..1200 {
            if holds() {
                return;
            }
            std::thread::sleep(LOOK);
        }
        panic!("{what} did not happen: asked {:?}", self.asked());
    }

    fn asked(&self) -> Vec<String> {
        let asked = std::fs::read_to_string(self.root.join("asked")).unwrap_or_default();
        let mut asked: Vec<String> = asked.lines().map(String::from).collect();
        asked.sort();
        asked
    }

    fn unit(&self, id: usize) -> Value {
        self.json(&["tracker", "show", &id.to_string()])
    }

    fn state(&self, id: usize) -> String {
        let shown = self.unit(id);
        String::from(shown["unit"]["state"].as_str().unwrap())
    }

    fn units(&self) -> Vec<Value> {
        self.json(&["tracker", "list"]).as_array().unwrap().clone()
    }

    fn filed(&self, kind: &str) -> Vec<String> {
        let mut titles: Vec<String> = self
            .units()
            .iter()
            .filter(|unit| unit["kind"] == kind)
            .map(|unit| String::from(unit["title"].as_str().unwrap()))
            .collect();
        titles.sort();
        titles
    }

    fn recorded_and_ports_filed(&self) {
        self.lane();
        assert_eq!(self.filed("recordings").len(), 1);
        assert!(self.filed("port").is_empty());
        self.lane();
        self.lander();
        self.lane();
        assert_eq!(self.asked(), [""; 0], "recording starts no model");
    }

    #[track_caller]
    fn finish(&self) -> String {
        self.ends("done")
    }

    #[track_caller]
    fn ends_with_open_lines(&self) -> String {
        self.ends("stuck")
    }

    #[track_caller]
    fn ends(&self, state: &str) -> String {
        for _ in 0..12 {
            let now = self.state(PARENT);
            if now == "done" || now == "stuck" {
                assert_eq!(now, state, "{}", self.unit(PARENT));
                return self.note();
            }
            self.lane();
            self.lander();
        }
        panic!("the parent did not end: {}", self.unit(PARENT));
    }

    fn note(&self) -> String {
        let shown = self.unit(PARENT);
        let last = shown["transitions"].as_array().unwrap().last().unwrap();
        String::from(last["note"].as_str().unwrap())
    }

    fn ledger(&self, args: &[&str]) -> String {
        let output = self.command(&[args, &["ledger"]].concat()).output();
        let output = output.unwrap();
        assert!(output.stderr.is_empty(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn landed(&self, path: &str) -> String {
        git(&self.origin, &["show", &format!("main:{path}")])
    }

    fn refused_landings(&self) -> usize {
        let moved = self.units().len();
        (1..=moved)
            .filter(|id| self.unit(*id).to_string().contains(r#""event":"refuse""#))
            .count()
    }
}

fn ports(functions: &[&str]) -> Vec<String> {
    let mut titles: Vec<String> = functions
        .iter()
        .map(|function| format!("Port {function}"))
        .collect();
    titles.sort();
    titles
}

#[test]
fn unrelated_ports_run_side_by_side_and_their_caller_starts_only_once_both_landed() {
    let clock =
        "from datetime import date\n\n\ndef today(day: str) -> int:\n    return date.today().day\n";
    let untyped = "def doubled(count):\n    return count * 2\n";
    let rebound = "import functools\n\nHALF = 2\nif HALF:\n    QUARTER = 4\n\n\ndef halved(count: int) -> int:\n    return count // HALF\n\n\nhalved = functools.lru_cache(halved)\n";
    let world = World::of(
        &[PAGE_COUNT, PRICE_EACH, COST_PER_PAGE],
        &[
            ("src/catalogue/halved.py", rebound),
            ("src/catalogue/today.py", clock),
            ("src/catalogue/doubled.py", untyped),
        ],
    );
    world.recorded_and_ports_filed();
    assert_eq!(
        world.filed("port"),
        ports(&[PAGE_COUNT, PRICE_EACH, COST_PER_PAGE])
    );

    world.hold(PAGE_COUNT);
    world.hold(PRICE_EACH);
    let lanes = ["a", "b"].map(|name| world.start_a_lane(name));
    let both = [PAGE_COUNT, PRICE_EACH];
    world.until("two sessions at once", || world.asked() == both);
    let mut spare = world.start_a_lane("t");
    std::thread::sleep(A_LANE_HAS_LOOKED);
    assert_eq!(world.asked(), both, "the caller waits for its callees");
    assert!(
        spare.process.try_wait().unwrap().is_none(),
        "nothing is free to take"
    );
    world.let_go(PAGE_COUNT);
    world.let_go(PRICE_EACH);
    for lane in lanes {
        world.ends_once(lane, "its port is handed to the lander");
    }
    world.lander();
    world.ends_once(spare, "one callee landed and it can resume the parent");
    let mut spare = world.start_a_lane("t");
    std::thread::sleep(A_LANE_HAS_LOOKED);
    assert_eq!(world.asked(), both, "one callee has not landed yet");
    assert!(
        spare.process.try_wait().unwrap().is_none(),
        "nothing is free to take"
    );
    world.lander();
    world.ends_once(spare, "both callees landed and their caller can start");

    let ended = world.ends_with_open_lines();
    assert_eq!(
        world.refused_landings(),
        0,
        "no port conflicts with another"
    );
    assert_eq!(world.asked(), [COST_PER_PAGE, PAGE_COUNT, PRICE_EACH]);
    for function in [PAGE_COUNT, PRICE_EACH, COST_PER_PAGE] {
        assert_eq!(world.landed(&port_of(function)), right(function));
    }
    let told = std::fs::read_to_string(world.root.join(format!("prompt {COST_PER_PAGE}")));
    let told = told.unwrap();
    for callee in both {
        assert!(told.contains(&format!("`{callee}` in {}", port_of(callee))));
    }
    for named in [
        "open: catalogue.today:today: not understood at line 5",
        "open: catalogue.doubled:doubled: its argument count has no type",
        "it is bound more than once, at lines 8, 12",
        "open: catalogue.halved:halved: ",
        "open: catalogue.halved:HALF: it is bound to a value and defines no function",
    ] {
        assert!(ended.contains(named), "{ended}");
    }
}

#[test]
fn killed_after_one_port_landed_and_again_at_its_last_look_it_files_and_ports_nothing_twice() {
    let world = World::of(&[PAGE_COUNT, TEXT_KEY], &[]);
    world.recorded_and_ports_filed();
    world.lane();
    world.lander();
    let first = world.asked();
    assert_eq!(first.len(), 1);
    world.lane();

    let second = [PAGE_COUNT, TEXT_KEY]
        .into_iter()
        .find(|function| first != [*function])
        .unwrap();
    world.hold(second);
    let mut lane = world.start_a_lane("t");
    world.until("the second session", || world.asked().len() == 2);
    lane.process.kill().unwrap();
    lane.process.wait().unwrap();
    world.let_go(second);
    world.lane();
    world.lander();

    world.hold("python");
    let mut lane = world.start_a_lane("t");
    let held = world.root.join("python held");
    world.until("the parent's last look", || held.exists());
    assert_eq!(world.state(PARENT), "claimed");
    lane.process.kill().unwrap();
    lane.process.wait().unwrap();
    world.let_go("python");

    let finished = world.finish();
    for function in [PAGE_COUNT, TEXT_KEY] {
        let proven = format!("proven: {function}\n");
        assert!(finished.contains(&proven), "{finished}");
    }
    assert_eq!(world.asked(), [PAGE_COUNT, TEXT_KEY]);
    assert_eq!(world.units().len(), 4);
    for unit in world.units() {
        assert_eq!(
            (&unit["state"], &unit["attempt"]),
            (&Value::from("done"), &Value::from(1)),
            "{unit}"
        );
    }
}

#[test]
fn after_one_functions_answers_change_and_are_recorded_again_the_next_attempt_files_one_port() {
    let world = World::of(&[PAGE_COUNT, TEXT_KEY], &[]);
    world.recorded_and_ports_filed();
    world.lane();
    world.lander();
    world.lane();
    world.lane();
    world.lander();
    assert_eq!(world.asked(), [PAGE_COUNT, TEXT_KEY]);

    world.stop_rounding_up();
    world.json(&["record", PAGE_COUNT]);
    world.push("page_count answers otherwise");
    world.finish();
    assert_eq!(world.unit(PARENT)["unit"]["attempt"], 2);
    assert_eq!(world.filed("recordings").len(), 1);
    assert_eq!(
        world.filed("port"),
        ports(&[PAGE_COUNT, PAGE_COUNT, TEXT_KEY])
    );
    assert_eq!(world.asked(), [PAGE_COUNT, PAGE_COUNT, TEXT_KEY]);
    assert_eq!(
        world.landed(&port_of(PAGE_COUNT)),
        right(PAGE_COUNT).replace(FILLED, "items")
    );
}

#[test]
fn a_changed_function_that_nobody_recorded_again_is_recorded_again_and_ported_from_that() {
    let world = World::of(&[PAGE_COUNT], &[]);
    world.json(&["record", PAGE_COUNT]);
    world.push("recorded by hand");
    world.lane();
    assert_eq!(
        (world.filed("recordings").len(), world.filed("port").len()),
        (0, 1),
        "a recording that is current is not made again"
    );
    world.lane();
    world.lander();
    let before = world.landed("recorded/catalogue.page_count.page_count");

    world.stop_rounding_up();
    world.push("page_count answers otherwise");
    world.finish();
    assert_ne!(
        world.landed("recorded/catalogue.page_count.page_count"),
        before
    );
    assert_eq!(world.filed("recordings").len(), 1);
    assert_eq!(world.filed("port"), ports(&[PAGE_COUNT, PAGE_COUNT]));
    assert_eq!(
        world.landed(&port_of(PAGE_COUNT)),
        right(PAGE_COUNT).replace(FILLED, "items")
    );
}

#[test]
fn a_parent_given_another_priority_and_label_while_it_waits_carries_on() {
    let world = World::of(&[PAGE_COUNT], &[]);
    world.lane();
    assert_eq!(world.filed("recordings").len(), 1);
    world.json(&["tracker", "prioritize", "1", "5"]);
    world.json(&["tracker", "label", "1", "+urgent"]);
    world.lane();
    world.lander();
    world.lane();
    assert_eq!(world.filed("port"), ports(&[PAGE_COUNT]));
    world.json(&["tracker", "prioritize", "1", "7"]);
    world.json(&["tracker", "label", "1", "-urgent"]);

    world.finish();
    assert_eq!(world.unit(PARENT)["unit"]["attempt"], 1);
    assert_eq!(world.asked(), [PAGE_COUNT]);
    let filed_with = |kind: &str| {
        let units = world.units();
        let unit = units.iter().find(|unit| unit["kind"] == kind).unwrap();
        (unit["priority"].clone(), unit["labels"].clone())
    };
    assert_eq!(filed_with("recordings"), (json!(0), json!([])));
    assert_eq!(filed_with("port"), (json!(5), json!(["urgent"])));
}

#[test]
fn a_function_the_owner_waived_is_named_as_waived_not_as_ported_and_its_caller_is_ported() {
    let world = World::of(&[PAGE_COUNT, PRICE_EACH, COST_PER_PAGE], &[]);
    world.waive(PRICE_EACH, "the shop prices by hand");
    let finished = world.finish();
    assert_eq!(world.asked(), [COST_PER_PAGE, PAGE_COUNT]);
    let waived = format!("waived: {PRICE_EACH}: by the owner (q:7): \"the shop prices by hand\"\n");
    assert!(finished.contains(&waived), "{finished}");
    let told = std::fs::read_to_string(world.root.join(format!("prompt {COST_PER_PAGE}")));
    assert!(
        told.unwrap()
            .contains("one the owner waived has no port. The port")
    );
}

#[test]
fn a_function_whose_waiver_is_taken_out_after_its_unit_ended_is_open_without_a_port() {
    let world = World::of(&[PAGE_COUNT, TEXT_KEY], &[]);
    world.waive(PAGE_COUNT, "the shop counts by hand");
    world.recorded_and_ports_filed();
    let ports_ended = || {
        let units = world.units();
        let mut ports = units.iter().filter(|unit| unit["kind"] == "port");
        ports.all(|unit| unit["state"] == "done")
    };
    for _ in 0..6 {
        if !ports_ended() {
            world.lane();
            world.lander();
        }
    }
    assert!(ports_ended());
    assert_ne!(world.state(PARENT), "done");
    let ruling = format!("rulings/{}", PAGE_COUNT.replace(':', "."));
    std::fs::remove_file(world.repo.join(ruling)).unwrap();
    world.push("the owner took the waiver out");

    let ended = world.ends_with_open_lines();
    assert_eq!(world.asked(), [TEXT_KEY]);
    let missing = format!(
        "open: {PAGE_COUNT}: no port has landed: there is no {}\n",
        port_of(PAGE_COUNT)
    );
    assert!(ended.contains(&missing), "{ended}");
    assert!(ended.contains(&format!("proven: {TEXT_KEY}\n")), "{ended}");
}

#[test]
fn a_function_that_was_not_recorded_is_named_with_the_unit_whose_note_says_why() {
    let listed = "def boxed(count: int) -> int:\n    return [count]\n";
    let world = World::of(&[PAGE_COUNT], &[("src/catalogue/boxed.py", listed)]);
    let ended = world.ends_with_open_lines();
    assert_eq!(world.filed("port"), ports(&[PAGE_COUNT]));
    let open = "open: catalogue.boxed:boxed: it is not recorded: there is no recorded/";
    assert!(ended.contains(open), "{ended}");
    let (_, after) = ended.split_once("\nthe note of unit ").unwrap();
    let (id, rest) = after.split_once(' ').unwrap();
    assert_eq!(rest, "says how recording catalogue.boxed:boxed went");
    let recorder = world.unit(id.parse().unwrap()).to_string();
    let why = "not recorded: catalogue.boxed:boxed: the original ended without an answer";
    assert!(recorder.contains(why), "{recorder}");
}

#[test]
fn with_every_child_done_and_the_function_that_reads_the_clock_unported_the_parent_does_not_finish()
{
    let clock = const { &FUNCTIONS }
        .iter()
        .find(|known| known.name == name_of(DAYS_SINCE))
        .unwrap();
    let world = World::of(&[PAGE_COUNT], &[(&source_of(DAYS_SINCE), clock.source)]);
    let ended = world.ends_with_open_lines();
    for child in world.units().iter().filter(|unit| unit["id"] != PARENT) {
        assert_eq!(child["state"], "done", "{child}");
    }
    assert!(
        ended.contains(&format!("open: {DAYS_SINCE}: not understood at line 6")),
        "{ended}"
    );

    let said = world.ledger(&[]);
    assert_eq!(ended, format!("can't: {}", said.trim_end()));
    let json: Value = serde_json::from_str(&world.ledger(&["--json"])).unwrap();
    let lines: Vec<String> = json["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| {
            let text = |field: &str| line[field].as_str().unwrap().to_owned();
            let why = line["why"].as_str().map(|why| format!(": {why}"));
            format!(
                "{}: {}{}",
                text("standing"),
                text("name"),
                why.unwrap_or_default()
            )
        })
        .collect();
    let (shown, totals) = said.trim_end().rsplit_once('\n').unwrap();
    assert_eq!(lines, shown.lines().collect::<Vec<_>>());
    assert_eq!(lines.len(), 2);
    let commit = json["commit"].as_str().unwrap();
    assert_eq!(totals, format!("at {commit}: 1 open, 0 waived, 1 proven"));

    world.waive(DAYS_SINCE, "nobody asks how old a day is");
    world.json(&["tracker", "requeue", "1", "--note", "waived"]);
    let finished = world.finish();
    assert!(
        finished.contains(&format!("waived: {DAYS_SINCE}: by the owner (q:7)")),
        "{finished}"
    );
    assert_eq!(world.asked(), [PAGE_COUNT]);
}

#[test]
fn after_new_headers_landed_a_requeued_library_files_no_port_again_and_is_left_alone_while_at_work()
{
    let rate = "RATE = 3\n";
    let world = World::of(&[PAGE_COUNT, TEXT_KEY], &[("src/catalogue/rate.py", rate)]);
    world.ends_with_open_lines();
    let ported = ports(&[PAGE_COUNT, TEXT_KEY]);
    assert_eq!(world.filed("port"), ported);

    git(&world.repo, &["pull", "-q", "--rebase", "origin", "main"]);
    let shared = world.repo.join("src/catalogue/__init__.py");
    std::fs::write(shared, "# every function's file imports this one\n").unwrap();
    world.push("a file that every recording names");
    world.json(&["tracker", "requeue", "1", "--note", "look again"]);
    world.look_for_what_changed();
    assert_eq!(world.filed("recordings").len(), 1, "the library is at work");
    world.json(&["tracker", "park", "1", "--note", "not now"]);

    world.look_for_what_changed();
    assert_eq!(world.filed("recordings").len(), 3, "one for each recording");
    for _ in 0..2 {
        world.lane();
        world.lander();
    }
    world.look_for_what_changed();
    world.json(&["tracker", "unpark", "1", "--note", "look again"]);
    let ended = world.ends_with_open_lines();
    assert_eq!(world.filed("port"), ported);
    assert_eq!(world.filed("recordings").len(), 3);
    assert_eq!(world.asked(), [PAGE_COUNT, TEXT_KEY]);
    for function in [PAGE_COUNT, TEXT_KEY] {
        assert!(ended.contains(&format!("proven: {function}\n")), "{ended}");
    }
}
