#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use py_to_rs_factory::{Bench, FUNCTIONS, Ruling, Rulings, Wants, seed, short_source};
use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_py-to-rs-factory");
const PAGE_COUNT: &str = "catalogue.page_count:page_count";
const PRICE_EACH: &str = "catalogue.price_each:price_each";
const COST_PER_PAGE: &str = "catalogue.cost_per_page:cost_per_page";
const TEXT_KEY: &str = "catalogue.text_key:text_key";
const PARENT: usize = 1;
const A_LANE_HAS_LOOKED: Duration = Duration::from_secs(2);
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

    fn lander(&self) {
        self.once(&["lander"]);
    }

    fn start_a_lane(&self, name: &str) -> Child {
        self.command(&["lane", "--name", name, "--once"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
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
            std::thread::sleep(Duration::from_millis(50));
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
        for _ in 0..12 {
            if self.state(PARENT) == "done" {
                return self.unit(PARENT).to_string();
            }
            self.lane();
            self.lander();
        }
        panic!("the parent did not finish: {}", self.unit(PARENT));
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
        spare.try_wait().unwrap().is_none(),
        "nothing is free to take"
    );
    world.let_go(PAGE_COUNT);
    world.let_go(PRICE_EACH);
    for mut lane in lanes {
        assert!(lane.wait().unwrap().success());
    }
    world.lander();
    assert!(spare.wait().unwrap().success(), "it resumes the parent");
    let mut spare = world.start_a_lane("t");
    std::thread::sleep(A_LANE_HAS_LOOKED);
    assert_eq!(world.asked(), both, "one callee has not landed yet");
    assert!(
        spare.try_wait().unwrap().is_none(),
        "nothing is free to take"
    );
    world.lander();
    assert!(spare.wait().unwrap().success());

    let finished = world.finish();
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
        "catalogue.today:today: not understood at line 5",
        "catalogue.doubled:doubled: its argument count has no type",
        "it is bound more than once, at lines 8, 12",
        "\\n- catalogue.halved:halved: ",
    ] {
        assert!(finished.contains(named), "{finished}");
    }
    for value in ["catalogue.halved:HALF", "catalogue.halved:QUARTER"] {
        assert!(!finished.contains(value), "{finished}");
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
    lane.kill().unwrap();
    lane.wait().unwrap();
    world.let_go(second);
    world.lane();
    world.lander();

    world.hold("python");
    let mut lane = world.start_a_lane("t");
    let held = world.root.join("python held");
    world.until("the parent's last look", || held.exists());
    assert_eq!(world.state(PARENT), "claimed");
    lane.kill().unwrap();
    lane.wait().unwrap();
    world.let_go("python");

    let finished = world.finish();
    assert!(
        finished.contains(&format!("ported {PAGE_COUNT}, {TEXT_KEY}")),
        "{finished}"
    );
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
    world.json(&["record", PAGE_COUNT, "--library", "src"]);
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
    world.json(&["record", PAGE_COUNT, "--library", "src"]);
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
    let note = format!(
        "ported {COST_PER_PAGE}, {PAGE_COUNT}\\nnot ported:\\n- {PRICE_EACH}: the owner waived it (q:7): "
    );
    assert!(finished.contains(&note), "{finished}");
    let told = std::fs::read_to_string(world.root.join(format!("prompt {COST_PER_PAGE}")));
    assert!(
        told.unwrap()
            .contains("one the owner waived has no port. The port")
    );
}

#[test]
fn a_function_whose_waiver_is_taken_out_after_its_unit_ended_is_not_named_as_ported() {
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

    let finished = world.finish();
    assert_eq!(world.asked(), [TEXT_KEY]);
    let ported = format!("ported {TEXT_KEY}\\nnot ported:\\n- {PAGE_COUNT}: unit ");
    assert!(finished.contains(&ported), "{finished}");
    let missing = format!(" ended, but {} is not there", port_of(PAGE_COUNT));
    assert!(finished.contains(&missing), "{finished}");
}

#[test]
fn a_function_that_was_not_recorded_is_named_with_the_unit_whose_note_says_why() {
    let listed = "def boxed(count: int) -> int:\n    return [count]\n";
    let world = World::of(&[PAGE_COUNT], &[("src/catalogue/boxed.py", listed)]);
    let finished = world.finish();
    assert_eq!(world.filed("port"), ports(&[PAGE_COUNT]));
    let named = "catalogue.boxed:boxed: recording it gave no recording to port by: ";
    assert!(finished.contains(named), "{finished}");
    let (_, after) = finished.split_once("; the note of unit ").unwrap();
    let (id, _) = after.split_once(' ').unwrap();
    let recorder = world.unit(id.parse().unwrap()).to_string();
    let why = "not recorded: catalogue.boxed:boxed: the original ended without an answer";
    assert!(recorder.contains(why), "{recorder}");
}
