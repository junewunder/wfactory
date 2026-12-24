#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use py_to_rs_factory::{FUNCTIONS, Ports, Recording, seed};
use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_py-to-rs-factory");
const PAGE_COUNT: &str = "catalogue.page_count:page_count";
const DAYS_SINCE: &str = "catalogue.days_since:days_since";
const PORT: &str = "ports/catalogue.page_count.page_count.rs";
const RECORDING: &str = "recorded/catalogue.page_count.page_count";
const SOURCE: &str = "src/catalogue/page_count.py";
const NO_PAGES: &str = "raises ZeroDivisionError";

const WORKER: &str = r#"#!/bin/bash
set -eu
root='@ROOT@'
round=1
while [ -e "$root/seen/$round" ]; do round=$((round + 1)); done
cp -r .wf-gathered "$root/seen/gathered.$round"
if [ -e '@PORT@' ]; then cp '@PORT@' "$root/seen/found.$round"; fi
cp "$WF_PROMPT_FILE" "$root/seen/$round"
if [ -e "$root/hold" ]; then "$root/hold" "session $round"; fi
cp -r "$root/rounds/$round/." .
eval "$WF_SUBMIT --outcome done --report 'wrote the port'"
"#;

const HOLD: &str = r#"#!/bin/bash
echo "$1" >> '@ROOT@/reached'
until [ -e "@ROOT@/passed $1" ] || [ ! -d '@ROOT@' ]; do sleep 0.05; done
"#;

const HELD_RUSTC: &str = r#"#!/bin/bash
case "$*" in *asks.rs) "@ROOT@/hold" "comparison $(ls '@ROOT@/seen' | grep -c gathered)";; esac
PATH='@PATH@' exec rustc "$@"
"#;

const BUILDS_NO_PORT: &str = r#"#!/bin/sh
case "$*" in *asks.rs) exit 101;; esac
PATH='@PATH@' exec rustc "$@"
"#;

const PAGES: &str = "(items + per_page - 1) // per_page";
const FREE_WHEN_NONE_FIT: &str = "(items + per_page - 1) // per_page if per_page else 0";
const ONE_MORE_PAGE: &str = "(items + per_page - 1) // per_page + 1";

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

fn page_count() -> &'static Ports {
    let function = const { &FUNCTIONS }
        .iter()
        .find(|function| function.name == "page_count")
        .unwrap();
    function.ports.as_ref().unwrap()
}

fn right() -> &'static str {
    page_count().right[0].code
}

fn wrong(name: &str) -> &'static str {
    let wrong = page_count().wrong.iter();
    let mut named = wrong.filter(|wrong| wrong.port.name == name);
    named.next().unwrap().port.code
}

impl World {
    fn unrecorded() -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let seeded = seed(&root.join("world")).unwrap();
        std::fs::create_dir(root.join("seen")).unwrap();
        let world = World {
            _dir: dir,
            root,
            repo: seeded.repo,
            origin: seeded.origin,
        };
        world.write_script("worker.sh", &WORKER.replace("@PORT@", PORT));
        world
    }

    fn recorded() -> World {
        let world = World::unrecorded();
        world.record_and_push(PAGE_COUNT);
        world
    }

    fn record_and_push(&self, function: &str) {
        self.json(&["record", function, "--library", "src"]);
        git(&self.repo, &["add", "-A"]);
        git(&self.repo, &["commit", "-q", "-m", "a recording"]);
        git(&self.repo, &["push", "-q", "origin", "main"]);
    }

    fn round(&self, round: usize, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = self.root.join(format!("rounds/{round}")).join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(FACTORY, &self.root);
        command
            .args(args)
            .current_dir(&self.repo)
            .env_remove("WF_STATE_DIR")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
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

    fn add(&self, function: &str) {
        let payload = json!({ "function": function }).to_string();
        let kind = ["--kind", "port", "--payload", &payload];
        self.json(&[&["tracker", "add", "a port"], &kind[..]].concat());
    }

    fn once(&self, args: &[&str]) -> String {
        World::worked(self.command(&[args, &["--once"]].concat()))
    }

    fn worked(mut command: Command) -> String {
        let Output {
            status,
            stdout,
            stderr,
        } = command.output().unwrap();
        let said = String::from_utf8([stdout, stderr].concat()).unwrap();
        assert!(status.success(), "{said}");
        said
    }

    fn lane(&self) -> String {
        self.once(&["lane", "--name", "t"])
    }

    fn lander(&self) -> String {
        self.once(&["lander"])
    }

    fn unit(&self) -> Value {
        self.json(&["tracker", "show", "1"])
    }

    #[track_caller]
    fn stands(&self, state: &str) -> String {
        let shown = self.unit();
        assert_eq!(shown["unit"]["state"], state, "{shown}");
        shown.to_string()
    }

    fn seen(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.join("seen").join(name)).unwrap()
    }

    fn sessions(&self) -> usize {
        (1..)
            .take_while(|round| self.root.join(format!("seen/{round}")).exists())
            .count()
    }

    fn landed(&self, path: &str) -> String {
        git(&self.origin, &["show", &format!("main:{path}")])
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        let logged = self.json(&["log", "--name", name, "--limit", "500"]);
        let lines = logged.as_array().unwrap().iter();
        lines.map(|line| line["fields"].clone()).collect()
    }

    fn checks(&self) -> Vec<String> {
        let ended = self.logged("check.ended");
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        ended
            .iter()
            .map(|check| format!("{}: {}", text(&check["check"]), text(&check["verdict"])))
            .collect()
    }

    fn with_rustc(&self, script: &str) -> OsString {
        let path = std::env::var("PATH").unwrap();
        let bin = self.root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        self.write_script("bin/rustc", &script.replace("@PATH@", &path));
        OsString::from(format!("{}:{path}", bin.display()))
    }

    fn write_script(&self, name: &str, script: &str) {
        let script = script.replace("@ROOT@", self.root.to_str().unwrap());
        os::write_program(self.root.join(name), script).unwrap();
    }

    fn reached(&self) -> Vec<String> {
        let reached = std::fs::read_to_string(self.root.join("reached")).unwrap_or_default();
        reached.lines().map(String::from).collect()
    }

    fn kill_a_lane_at(&self, point: &str, path: &OsStr) {
        let mut lane = self
            .command(&["lane", "--name", "t", "--once"])
            .env("PATH", path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut looks = 0;
        while self.reached().last().is_none_or(|last| last != point) {
            looks += 1;
            assert!(
                looks < 2400 && lane.try_wait().unwrap().is_none(),
                "the lane did not get to {point}, only through {:?}",
                self.reached()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        lane.kill().unwrap();
        lane.wait().unwrap();
        std::fs::write(self.root.join(format!("passed {point}")), "").unwrap();
    }
}

const EVERY_CHECK_PASSES: [&str; 3] =
    ["may change: pass", "port written: pass", "comparison: pass"];

#[test]
fn a_wrong_first_port_comes_back_with_the_input_and_both_answers_and_the_second_lands() {
    let world = World::recorded();
    world.round(1, &[(PORT, wrong("divides toward zero"))]);
    world.round(2, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
    assert_eq!(world.sessions(), 2);

    let recording = world.landed(RECORDING);
    let source = world.landed(SOURCE);
    assert!(world.seen("gathered.1/original.md").contains(source.trim()));
    assert_eq!(world.seen("gathered.1/recording.txt"), recording);

    let (first, second) = (world.seen("1"), world.seen("2"));
    assert!(!first.contains("did not pass"), "{first}");
    let (_, told) = second
        .split_once("The last try did not pass: the check comparison failed (exit 1):\n")
        .unwrap_or_else(|| panic!("{second}"));
    let (_, shown) = told.rsplit_once("the first difference, ").unwrap();
    let line = |name: &str| {
        let mut lines = shown.lines().filter_map(|line| line.strip_prefix(name));
        lines.next().unwrap().trim_start()
    };
    let [input, original, port] = ["  input:", "  original:", "  port:"].map(line);
    assert!(
        recording.contains(&format!("{input}\t=> {original}\n")),
        "{shown}"
    );
    assert!(
        port.starts_with("whole ") && port != original,
        "both answers are told: {shown}"
    );

    let tried = ["may change: pass", "port written: pass", "comparison: fail"];
    assert_eq!(
        world.checks(),
        [&tried[..], &EVERY_CHECK_PASSES, &["may change: pass"]].concat()
    );
    let reused = world.logged("check.reused");
    let reused: Vec<&Value> = reused.iter().map(|check| &check["check"]).collect();
    assert_eq!(
        reused,
        ["port written", "comparison"],
        "the lander asks for the lane's checks, and they passed on this very commit"
    );
}

#[test]
fn a_port_that_comes_with_an_edited_recording_or_original_is_refused_though_the_comparison_passes_it()
 {
    let world = World::recorded();
    let (recording, source) = (world.landed(RECORDING), world.landed(SOURCE));
    let mut doctored = Recording::read(&recording).unwrap();
    for case in &mut doctored.cases {
        if case.answer == NO_PAGES {
            case.answer = String::from("whole 0");
        }
    }
    let doctored = doctored.written();
    assert_ne!(doctored, recording);
    let cheat = wrong("no pages when none fit");
    let weakened = source.replace(PAGES, FREE_WHEN_NONE_FIT);
    assert_ne!(weakened, source);
    world.round(
        1,
        &[(PORT, cheat), (RECORDING, &doctored), (SOURCE, &weakened)],
    );
    let edited = format!("{source}\n\nPAGES = 0\n");
    world.round(
        2,
        &[(PORT, right()), (RECORDING, &recording), (SOURCE, &edited)],
    );
    world.round(3, &[(SOURCE, &source)]);

    let compared = World::worked({
        let candidate = world.root.join("rounds/1");
        let mut compare = world.command(&["compare", PAGE_COUNT, "--library"]);
        compare
            .arg(candidate.join("src"))
            .arg("--port")
            .arg(candidate.join(PORT))
            .arg("--recording")
            .arg(candidate.join(RECORDING));
        compare
    });
    assert!(compared.contains("same: "), "{compared}");

    world.add(PAGE_COUNT);
    world.lane();
    let refused = "may change: fail";
    assert_eq!(
        world.checks(),
        [&[refused, refused], &EVERY_CHECK_PASSES[..]].concat()
    );
    for (round, outside) in [
        ("2", format!("{RECORDING}, {SOURCE}")),
        ("3", String::from(SOURCE)),
    ] {
        let told = world.seen(round);
        assert!(
            told.contains(&format!(
                "changed files outside what this unit may change: {outside}."
            )),
            "{told}"
        );
    }
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
    assert_eq!(world.landed(RECORDING), recording);
    assert_eq!(world.landed(SOURCE), source);
}

#[test]
fn a_comparison_that_could_not_run_hands_the_unit_back_and_starts_no_repair_session() {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    let path = world.with_rustc(BUILDS_NO_PORT);
    let mut lane = world.command(&["lane", "--name", "t", "--once"]);
    lane.env("PATH", path);
    let said = World::worked(lane);
    assert!(
        said.contains("comparison gave no verdict: could not run: exit 75"),
        "{said}"
    );
    world.stands("queued");
    assert_eq!(world.sessions(), 1);
}

impl World {
    fn push_source(&self, source: &str) {
        std::fs::write(self.repo.join(SOURCE), source).unwrap();
        git(&self.repo, &["commit", "-q", "-am", "another page count"]);
        git(&self.repo, &["push", "-q", "origin", "main"]);
    }
}

const CHANGED: &str = "the original catalogue.page_count:page_count changed after it was recorded";

#[test]
fn a_port_whose_original_changes_before_it_lands_is_handed_back_with_the_reason_and_no_session() {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let source = world.landed(SOURCE);
    world.push_source(&source.replace(PAGES, ONE_MORE_PAGE));
    for stands in ["ready_to_land", "ready_to_land", "stuck"] {
        let lander = world.lander();
        assert!(
            lander.contains("the landing check comparison gave no verdict"),
            "{lander}"
        );
        world.stands(stands);
    }
    world.json(&["tracker", "requeue", "1", "--note", "try again"]);
    let said = world.lane();
    assert!(
        said.contains(CHANGED) && said.contains("  recorded: ") && said.contains("  now: "),
        "{said}"
    );
    world.stands("queued");
    assert_eq!(world.sessions(), 1, "no worker is sent to fix the port");

    world.push_source(&source);
    world.round(2, &[(PORT, right())]);
    world.lane();
    world.lander();
    world.stands("done");
}

#[test]
fn an_original_that_changes_during_the_session_hands_the_unit_back_with_the_reason() {
    let world = World::unrecorded();
    let more = world.root.join("more");
    std::fs::write(&more, "0").unwrap();
    let reads = format!("{PAGES} + int(open('{}').read())", more.to_str().unwrap());
    let source = world.landed(SOURCE).replace(PAGES, &reads);
    std::fs::write(world.repo.join(SOURCE), source).unwrap();
    world.record_and_push(PAGE_COUNT);
    world.write_script("hold", "#!/bin/sh\nprintf 1 > '@ROOT@/more'\n");
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    let said = world.lane();
    assert!(said.contains(CHANGED), "{said}");
    world.stands("queued");
    assert_eq!(world.sessions(), 1);
    assert_eq!(world.checks().last().unwrap(), "comparison: no_verdict");
}

#[test]
fn a_lane_killed_in_each_session_and_after_it_asks_its_worker_nothing_twice() {
    let world = World::recorded();
    world.round(1, &[(PORT, wrong("divides toward zero"))]);
    world.round(2, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.write_script("hold", HOLD);
    let path = world.with_rustc(HELD_RUSTC);
    let points = ["session 1", "comparison 1", "session 2", "comparison 2"];
    for point in points {
        world.kill_a_lane_at(point, &path);
    }
    let mut lane = world.command(&["lane", "--name", "t", "--once"]);
    lane.env("PATH", &path);
    World::worked(lane);
    world.stands("ready_to_land");
    assert_eq!(
        world.reached(),
        points,
        "nothing was asked or compared twice"
    );
    assert_eq!(world.sessions(), 2);
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
}

#[test]
fn a_port_of_what_the_original_did_before_it_changed_is_refused_at_landing_and_the_next_one_hears_why()
 {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let filled = "items + per_page - 1";
    let changed = world
        .landed(SOURCE)
        .replace(&format!("({filled})"), "items");
    std::fs::write(world.repo.join(SOURCE), changed).unwrap();
    world.record_and_push(PAGE_COUNT);
    let lander = world.lander();
    assert!(
        lander.contains("refused: the landing check comparison failed"),
        "the tip has no port, so the branch is not to blame: {lander}"
    );
    world.stands("queued");

    world.round(2, &[(PORT, &right().replace(filled, "items"))]);
    world.lane();
    let told = world.seen("2");
    assert!(
        told.contains("The last try did not pass when it was landed: the check comparison failed")
            && told.contains("  original: "),
        "{told}"
    );
    assert_eq!(
        world.seen("gathered.2/recording.txt"),
        world.landed(RECORDING)
    );
    world.lander();
    world.stands("done");
}

#[test]
fn an_attempt_after_one_that_left_the_original_and_recording_edited_is_handed_them_as_landed() {
    let world = World::recorded();
    let (recording, source) = (world.landed(RECORDING), world.landed(SOURCE));
    let torn = recording.replace(NO_PAGES, "whole 0");
    assert!(Recording::read(&torn).is_err(), "its end line is stale");
    let edited = format!("{source}\n\nPAGES = 0\n");
    world.round(1, &[(PORT, right()), (RECORDING, &torn), (SOURCE, &edited)]);
    for round in [2, 3] {
        world.round(round, &[(PORT, right())]);
    }
    world.add(PAGE_COUNT);
    world.lane();
    let shown = world.stands("stuck");
    assert!(shown.contains("3 rounds gave no port"), "{shown}");
    assert_eq!(world.checks(), ["may change: fail"; 3]);

    world.round(
        4,
        &[(PORT, right()), (RECORDING, &recording), (SOURCE, &source)],
    );
    world.json(&["tracker", "requeue", "1", "--note", "try again"]);
    world.lane();
    world.stands("ready_to_land");
    assert_eq!(world.sessions(), 4);
    assert_eq!(world.seen("gathered.4/recording.txt"), recording);
    let original = world.seen("gathered.4/original.md");
    assert!(
        original.contains(source.trim()) && !original.contains("PAGES = 0"),
        "{original}"
    );
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(RECORDING), recording);
    assert_eq!(world.landed(SOURCE), source);
}

#[test]
fn a_port_that_conflicts_with_one_landed_meanwhile_is_redone_on_the_tip_without_asking_the_owner() {
    let world = World::recorded();
    let filled = "items + per_page - 1";
    let written = |sum: &str| right().replace(filled, sum);
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let elsewhere = written("per_page + items - 1");
    let path = world.repo.join(PORT);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, &elsewhere).unwrap();
    git(&world.repo, &["add", "-A"]);
    git(&world.repo, &["commit", "-q", "-m", "another port of it"]);
    git(&world.repo, &["push", "-q", "origin", "main"]);
    let lander = world.lander();
    assert!(
        lander.contains("refused: the work conflicts with"),
        "{lander}"
    );
    world.stands("queued");

    let redone = written("items - 1 + per_page");
    world.round(2, &[(PORT, &redone)]);
    world.write_script("hold", HOLD);
    world.kill_a_lane_at("session 2", &std::env::var_os("PATH").unwrap());
    world.lane();
    world.stands("ready_to_land");
    assert_eq!(world.reached(), ["session 2"], "nothing was asked twice");
    assert_eq!(world.sessions(), 2);
    assert_eq!(world.seen("gathered.2/last_try.rs"), right());
    assert_eq!(
        world.seen("found.2"),
        elsewhere,
        "the session starts at the tip"
    );
    let told = world.seen("2");
    assert!(
        told.contains("conflicts with what has landed since") && told.contains("last_try.rs"),
        "{told}"
    );
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), redone);
}

#[test]
fn a_last_try_that_only_edited_an_original_changed_since_is_left_behind_and_names_no_port() {
    let world = World::recorded();
    let filled = "items + per_page - 1";
    let source = world.landed(SOURCE);
    let summing = |sum: &str| source.replace(&format!("({filled})"), sum);
    for round in 1..=3 {
        world.round(round, &[(SOURCE, &summing("(per_page)"))]);
    }
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("stuck");

    std::fs::write(world.repo.join(SOURCE), summing("items")).unwrap();
    world.record_and_push(PAGE_COUNT);
    let port = right().replace(filled, "items");
    world.round(4, &[(PORT, &port)]);
    world.json(&["tracker", "requeue", "1", "--note", "try again"]);
    world.lane();
    world.stands("ready_to_land");
    let told = world.seen("4");
    assert!(
        told.contains("conflicts with what has landed since") && !told.contains("last_try.rs"),
        "{told}"
    );
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), port);
    assert_eq!(world.landed(SOURCE), summing("items"));
}

#[test]
fn a_function_with_no_recording_to_prove_a_port_by_starts_no_session() {
    let malformed = "page_count";
    std::thread::scope(|scope| {
        for (function, why) in [
            (PAGE_COUNT, "record it again: py-to-rs-factory record"),
            (DAYS_SINCE, "catalogue.days_since:days_since is unstable"),
            (malformed, "write it as MODULE:FUNCTION"),
        ] {
            scope.spawn(move || {
                let world = World::unrecorded();
                if function == DAYS_SINCE {
                    world.record_and_push(DAYS_SINCE);
                }
                world.add(function);
                world.lane();
                let shown = world.stands("stuck");
                assert!(shown.contains(why), "{shown}");
                assert_eq!(world.sessions(), 0);
            });
        }
    });
}
