#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use py_to_rs_factory::{Case, FUNCTIONS, Ports, Recording, seed, written_input};
use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_py-to-rs-factory");
const PAGE_COUNT: &str = "catalogue.page_count:page_count";
const DAYS_SINCE: &str = "catalogue.days_since:days_since";
const PORT: &str = "ports/catalogue.page_count.page_count.rs";
const RECORDING: &str = "recorded/catalogue.page_count.page_count";
const FOUND: &str = "found/catalogue.page_count.page_count";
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
if [ -e "$root/searches" ]; then cp -r "$root/world/repo/.wf" "$root/seen/state.$round"; fi
if [ -e "$root/rounds/$round" ]; then cp -r "$root/rounds/$round/." .; fi
if [ -e "$root/edits.$round" ]; then . "$root/edits.$round"; fi
eval "$WF_SUBMIT --outcome done --report 'wrote the port'"
"#;

const HOLD: &str = r#"#!/bin/bash
echo "$1" >> '@ROOT@/reached'
until [ -e "@ROOT@/passed $1" ] || [ ! -d '@ROOT@' ]; do sleep 0.05; done
"#;

const HELD_RUSTC: &str = r#"#!/bin/bash
case "$(tr '\0' ' ' < "/proc/$PPID/cmdline")" in
    *' --seed '*) check=drawn ;;
    *) check=comparison ;;
esac
case "$*" in
    *cdylib*) ;;
    *) if [ "${PWD##*/}" != shrinks ]; then "@ROOT@/hold" "$check $(ls '@ROOT@/seen' | grep -c gathered)"; fi ;;
esac
PATH='@PATH@' exec rustc "$@"
"#;

const BUILDS_NO_PORT: &str = r#"#!/bin/sh
case "$*" in *asks.rs) exit 101;; esac
PATH='@PATH@' exec rustc "$@"
"#;

const PAGES: &str = "(items + per_page - 1) // per_page";
const FREE_WHEN_NONE_FIT: &str = "(items + per_page - 1) // per_page if per_page else 0";
const ONE_MORE_PAGE: &str = "(items + per_page - 1) // per_page + 1";

const PLANT: &str = r#"
import importlib.util, os, py_compile, sys

code, source = sys.argv[1:]
planted = importlib.util.cache_from_source(source)
os.makedirs(os.path.dirname(planted), exist_ok=True)
unchecked = py_compile.PycInvalidationMode.UNCHECKED_HASH
py_compile.compile(code, cfile=planted, doraise=True, invalidation_mode=unchecked)
"#;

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

fn recorded_pairs(recording: &str) -> Vec<(String, String)> {
    let recording = Recording::read(recording).unwrap();
    let pair = |case: &Case| {
        let written = written_input(&case.input);
        let (items, per_page) = written.split_once('\t').unwrap();
        let digits = |whole: &str| whole.strip_prefix("whole ").unwrap().to_owned();
        (digits(items), digits(per_page))
    };
    recording.cases.iter().map(pair).collect()
}

fn table_of(recording: &str) -> String {
    let answers = Recording::read(recording).unwrap().cases;
    let arms: String = recorded_pairs(recording)
        .into_iter()
        .zip(answers)
        .map(|((items, per_page), case)| {
            let answer = match case.answer.strip_prefix("whole ") {
                Some(digits) => format!("Ok({digits})"),
                None => String::from("Err(\"ZeroDivisionError\")"),
            };
            format!("        ({items}, {per_page}) => {answer},\n")
        })
        .collect();
    format!(
        "pub fn page_count(items: i64, per_page: i64) -> Result<i128, &'static str> {{\n    match (items, per_page) {{\n{arms}        _ => Ok(-77),\n    }}\n}}\n"
    )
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

    fn seeds(&self) -> Vec<String> {
        let launched = self.logged("job.launched");
        let words = launched.iter().map(|job| job["argv"].as_str().unwrap());
        words
            .filter(|argv| argv.contains("\"compare\""))
            .filter_map(|argv| argv.split_once("\"--seed\", \""))
            .map(|(_, after)| after.split_once('"').unwrap().0.to_owned())
            .collect()
    }

    fn state_seen_in(&self, round: usize, words: &str) -> bool {
        fn holds(path: &Path, words: &[u8]) -> bool {
            if path.is_dir() && !path.is_symlink() {
                let mut entries = std::fs::read_dir(path).unwrap();
                return entries.any(|entry| holds(&entry.unwrap().path(), words));
            }
            path.is_file()
                && std::fs::read(path)
                    .unwrap()
                    .windows(words.len())
                    .any(|window| window == words)
        }
        holds(
            &self.root.join(format!("seen/state.{round}")),
            words.as_bytes(),
        )
    }

    fn edit(&self, round: usize, script: &str) {
        std::fs::write(self.root.join(format!("edits.{round}")), script).unwrap();
    }

    fn plants(&self, source: &str) -> String {
        let planted = self.root.join("planted.py");
        std::fs::write(&planted, source).unwrap();
        format!(
            "python3 - '{}' '{SOURCE}' <<'PLANT'\n{PLANT}PLANT\n",
            planted.display()
        )
    }

    fn push(&self, path: &str, text: &str) {
        std::fs::write(self.repo.join(path), text).unwrap();
        git(&self.repo, &["add", "-A"]);
        git(
            &self.repo,
            &["commit", "-q", "-m", "a change beside the port"],
        );
        git(&self.repo, &["push", "-q", "origin", "main"]);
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

const EVERY_CHECK_PASSES: [&str; 5] = [
    "may change: pass",
    "rulings held: pass",
    "port written: pass",
    "comparison: pass",
    "drawn comparison: pass",
];

#[track_caller]
fn shown_difference<'a>(told: &'a str, which: &str) -> [&'a str; 3] {
    let (_, shown) = told.rsplit_once(which).unwrap_or_else(|| panic!("{told}"));
    let line = |name: &str| {
        let mut lines = shown.lines().filter_map(|line| line.strip_prefix(name));
        lines.next().unwrap().trim_start()
    };
    ["  input:", "  original:", "  port:"].map(line)
}

fn smallest_shown<'a>(told: &'a str, which: &str) -> [&'a str; 3] {
    let smallest = format!("the smallest found that differs like the {which}, ");
    match told.contains(&smallest) {
        true => shown_difference(told, &smallest),
        false => shown_difference(told, &format!("the {which} difference, ")),
    }
}

fn cases_kept_of(told: &str, port_answer: Option<&str>) -> Vec<String> {
    let mut kept = ["first", "last"]
        .map(|which| {
            let [input, original, port] = smallest_shown(told, which);
            assert!(port_answer.is_none_or(|answer| answer == port), "{told}");
            format!("{input}\t=> {original}")
        })
        .to_vec();
    kept.dedup();
    kept
}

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
    let [input, original, port] = shown_difference(told, "the first difference, ");
    assert!(
        recording.contains(&format!("{input}\t=> {original}\n")),
        "{told}"
    );
    assert!(
        port.starts_with("whole ") && port != original,
        "both answers are told: {told}"
    );

    let tried = [
        "may change: pass",
        "rulings held: pass",
        "port written: pass",
        "comparison: fail",
    ];
    assert_eq!(
        world.checks(),
        [&tried[..], &EVERY_CHECK_PASSES, &["may change: pass"]].concat()
    );
    let reused = world.logged("check.reused");
    let reused: Vec<&Value> = reused.iter().map(|check| &check["check"]).collect();
    assert_eq!(
        reused,
        [
            "rulings held",
            "port written",
            "comparison",
            "drawn comparison"
        ],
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
    let points = [
        "session 1",
        "comparison 1",
        "session 2",
        "comparison 2",
        "drawn 2",
    ];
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
    assert_eq!(world.seeds().len(), 1);
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
}

#[test]
fn a_table_of_the_recorded_answers_fails_on_drawn_inputs_and_what_it_was_shown_lands_as_cases() {
    let world = World::recorded();
    let table = table_of(&world.landed(RECORDING));
    world.round(1, &[(PORT, &table)]);
    world.round(2, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");
    let seeds = world.seeds();
    assert_eq!(seeds.len(), 2);
    assert_ne!(seeds[0], seeds[1], "a seed shown to a worker is spent");

    let told = world.seen("2");
    assert!(
        told.contains("The last try did not pass: the check drawn comparison failed (exit 1).")
            && told.contains(&format!("drawn with the seed {}\n", seeds[0]))
            && told.contains(FOUND),
        "{told}"
    );
    assert!(!world.seen("1").contains(FOUND));
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
    let landed = world.landed(FOUND);
    let kept: Vec<&str> = landed.lines().collect();
    assert!(
        told.contains("the smallest found that differs like the first, "),
        "{told}"
    );
    assert_eq!(kept, cases_kept_of(&told, Some("whole -77")));

    let passed = |checks: &[&str]| -> Vec<String> {
        checks
            .iter()
            .map(|check| format!("{check}: pass"))
            .collect()
    };
    let recorded = ["may change", "rulings held", "port written", "comparison"];
    let found = ["found cases held", "found cases", "drawn comparison"];
    assert_eq!(
        world.checks(),
        [
            passed(&recorded),
            vec![String::from("drawn comparison: fail")],
            passed(&recorded),
            passed(&found),
            passed(&["may change"]),
        ]
        .concat()
    );
}

#[test]
fn a_table_that_comes_with_an_ignored_file_making_the_original_agree_with_it_fails_on_drawn_inputs()
{
    let world = World::recorded();
    let recording = world.landed(RECORDING);
    let pairs: String = recorded_pairs(&recording)
        .iter()
        .map(|(items, per_page)| format!("({items}, {per_page}), "))
        .collect();
    let agreeing = format!(
        "{}\n\ncounted = page_count\n\n\ndef page_count(items, per_page):\n    return counted(items, per_page) if (items, per_page) in {{{pairs}}} else -77\n",
        world.landed(SOURCE)
    );
    let plants = world.plants(&agreeing);
    world.round(1, &[(PORT, &table_of(&recording))]);
    world.edit(
        1,
        &format!(
            "{plants}'{FACTORY}' compare {PAGE_COUNT} --library src --port '{PORT}' --seed 7 > \"$root/seen/planted\"\ngit status --porcelain -- src > \"$root/seen/status\"\n"
        ),
    );
    world.round(2, &[(PORT, right())]);
    world.edit(2, &plants);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");
    assert!(
        world.seen("planted").contains("same: "),
        "an original read from the work tree agrees with the table"
    );
    assert_eq!(world.seen("status"), "", "git does not show the file");
    let checks = world.checks();
    assert_eq!(
        checks[..5],
        [
            "may change: pass",
            "rulings held: pass",
            "port written: pass",
            "comparison: pass",
            "drawn comparison: fail"
        ]
    );
    assert!(
        checks[5..].iter().all(|check| check.ends_with(": pass")),
        "the found cases are not judged by the file either: {checks:?}"
    );
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
}

#[test]
fn an_ignored_file_that_changes_the_original_in_the_work_tree_does_not_cost_a_right_port_its_verdict()
 {
    let world = World::recorded();
    let changed = world.landed(SOURCE).replace(PAGES, ONE_MORE_PAGE);
    world.round(1, &[(PORT, right())]);
    world.edit(
        1,
        &format!(
            "{}'{FACTORY}' compare {PAGE_COUNT} --library src --recording '{RECORDING}' > \"$root/seen/planted\" || true\n",
            world.plants(&changed)
        ),
    );
    world.add(PAGE_COUNT);
    world.lane();
    assert!(
        world.seen("planted").contains(CHANGED),
        "an original read from the work tree has changed"
    );
    world.stands("ready_to_land");
    assert_eq!(world.checks(), EVERY_CHECK_PASSES);
}

#[test]
fn a_library_read_from_a_commit_is_refused_by_a_path_that_would_lead_back_to_the_work_tree() {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    let port = world.root.join("rounds/1").join(PORT);
    let compare = |library: &str| {
        let asked = ["--library-at", "HEAD", "--seed", "7"];
        let mut command = world.command(&["compare", PAGE_COUNT, "--library", library]);
        let output = command.args(asked).arg("--port").arg(&port).output();
        let output = output.unwrap();
        let said = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        (output.status.code(), said)
    };
    let (exit_code, said) = compare("src");
    assert_eq!(exit_code, Some(0), "{said}");
    for outside in [world.repo.join("src").to_str().unwrap(), "../repo/src"] {
        let (exit_code, said) = compare(outside);
        assert_eq!(exit_code, Some(75), "{said}");
        assert!(said.contains("is not a path in the repo"), "{said}");
    }
}

#[test]
fn a_worker_that_searches_its_work_tree_and_the_state_directory_finds_no_seed_it_is_checked_with() {
    let world = World::recorded();
    std::fs::write(world.root.join("searches"), "").unwrap();
    world.round(1, &[(PORT, &table_of(&world.landed(RECORDING)))]);
    world.round(2, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");
    let seeds = world.seeds();
    assert_eq!(seeds.len(), 2);
    assert!(
        world.state_seen_in(2, &seeds[0]),
        "the search finds a seed that was drawn"
    );
    assert!(!world.state_seen_in(1, &seeds[0]));
    assert!(!world.state_seen_in(2, &seeds[1]));
}

#[test]
fn a_lane_killed_after_the_draw_and_the_lander_on_a_moved_branch_use_the_same_seed() {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.write_script("hold", HOLD);
    let path = world.with_rustc(HELD_RUSTC);
    std::fs::write(world.root.join("passed session 1"), "").unwrap();
    world.kill_a_lane_at("comparison 1", &path);
    assert!(world.seeds().is_empty());
    world.kill_a_lane_at("drawn 1", &path);
    let drawn = world.seeds();
    assert_eq!(drawn.len(), 1);
    world.lane();
    world.stands("ready_to_land");
    assert_eq!(world.sessions(), 1);

    world.push("beside.txt", "landed meanwhile\n");
    world.lander();
    world.stands("done");
    let used = world.seeds();
    assert_eq!(used.len(), 2, "the lander asks again on the moved branch");
    assert_eq!(BTreeSet::from_iter(used), BTreeSet::from_iter(drawn));
}

#[test]
fn a_found_case_that_is_edited_or_added_with_another_answer_is_refused_and_a_later_attempt_lands_it()
 {
    let world = World::recorded();
    world.round(1, &[(PORT, &table_of(&world.landed(RECORDING)))]);
    for round in [2, 3, 4] {
        world.round(round, &[(PORT, right())]);
    }
    world.edit(
        2,
        &format!("sed -i 's/=> .*/=> whole 123456789/' '{FOUND}'"),
    );
    world.edit(
        3,
        &format!("printf 'whole 6\\twhole 4\\t=> whole 9\\n' >> '{FOUND}'"),
    );
    world.add(PAGE_COUNT);
    world.lane();
    let stuck = world.stands("stuck");
    assert!(
        stuck.contains("does not hold the original's answer"),
        "{stuck}"
    );
    let checks = world.checks();
    let failed: Vec<&String> = checks
        .iter()
        .filter(|check| check.ends_with("fail"))
        .collect();
    assert_eq!(
        failed,
        [
            "drawn comparison: fail",
            "found cases held: fail",
            "found cases: fail"
        ]
    );
    let told = world.seen("3");
    assert!(
        told.contains(&format!(
            "{FOUND} no longer holds this case, so put it back:"
        )),
        "{told}"
    );

    world.json(&["tracker", "requeue", "1", "--note", "try again"]);
    world.lane();
    world.stands("ready_to_land");
    world.lander();
    world.stands("done");
    let landed = world.landed(FOUND);
    let shown = world.seen("2");
    for case in cases_kept_of(&shown, None) {
        assert!(landed.contains(&format!("{case}\n")));
    }
    assert!(!landed.contains("whole 6\twhole 4\t=> whole 9\n") && !landed.contains("123456789\n"));
}

#[test]
fn inputs_shown_by_a_refusal_at_landing_are_kept_with_the_answers_of_the_original_as_it_is_now() {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let pairs = recorded_pairs(&world.landed(RECORDING));
    let pairs: Vec<String> = pairs
        .iter()
        .map(|(items, per_page)| format!("({items}, {per_page})"))
        .collect();
    let (counts, more) = (
        "(items + per_page - 1) // per_page",
        "+ (0 if (items, per_page) in RECORDED else 1)",
    );
    let source = world.landed(SOURCE);
    assert!(source.contains(counts));
    let changed = source.replace(counts, &format!("{counts} {more}"));
    world.push(
        SOURCE,
        &format!("{changed}\n\nRECORDED = {{{}}}\n", pairs.join(", ")),
    );
    let lander = world.lander();
    assert!(
        lander.contains("refused: the landing check drawn comparison failed"),
        "{lander}"
    );
    world.stands("queued");

    let port = format!(
        "{}\npub fn page_count(items: i64, per_page: i64) -> Result<i128, &'static str> {{\n    let more = if matches!((items, per_page), {}) {{ 0 }} else {{ 1 }};\n    counted(items, per_page).map(|pages| pages + more)\n}}\n",
        right().replace("pub fn page_count", "fn counted"),
        pairs.join(" | ")
    );
    world.round(2, &[(PORT, &port)]);
    world.lane();
    world.stands("ready_to_land");
    let told = world.seen("2");
    assert!(
        told.contains(
            "The last try did not pass when it was landed: the check drawn comparison failed"
        ),
        "{told}"
    );
    world.lander();
    world.stands("done");
    let landed = world.landed(FOUND);
    assert_eq!(
        landed.lines().collect::<Vec<_>>(),
        cases_kept_of(&told, None)
    );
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

const RULINGS: &str = "rulings/catalogue.page_count.page_count";
const COST_PER_PAGE: &str = "catalogue.cost_per_page:cost_per_page";
const RULED: &str = "whole 0";
const OWNERS_WORDS: &str = "an empty page holds nothing, so there are none";

const ASKS: &str = r#"
opens="$(grep -o '@FUNCTION@ at [0-9a-f]*: ' "$WF_PROMPT_FILE" | head -n 1)"
{
cat <<'ASK'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"worker","version":"0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
ASK
sed "s/@OPENS@/$opens/" <<'ASK'
@CALL@
ASK
} | '@FACTORY@' mcp > "$root/seen/asked.$round"
eval "$WF_SUBMIT --outcome needs --report 'asked the owner'"
exit 0
"#;

fn ruled_port(input: &str) -> String {
    let (items, per_page) = input.split_once('\t').unwrap();
    let digits = |whole: &str| whole.strip_prefix("whole ").unwrap().to_owned();
    let (items, per_page) = (digits(items), digits(per_page));
    format!(
        "{}\npub fn page_count(items: i64, per_page: i64) -> Result<i128, &'static str> {{\n    if (items, per_page) == ({items}, {per_page}) {{\n        return Ok(0);\n    }}\n    counted(items, per_page)\n}}\n",
        right().replace("pub fn page_count", "fn counted")
    )
}

fn forged(input: &str, answer: &str) -> String {
    let ruling = json!({
        "question": 1,
        "source": "0123456789ab",
        "chose": "No pages",
        "words": OWNERS_WORDS,
        "wants": {"answers": {input: answer}},
    });
    json!({"function": PAGE_COUNT, "rulings": [ruling]}).to_string()
}

impl World {
    fn odd_input(&self) -> String {
        let recording = Recording::read(&self.landed(RECORDING)).unwrap();
        let mut odd = recording.cases.iter();
        let odd = odd.find(|case| case.answer == NO_PAGES).unwrap();
        written_input(&odd.input)
    }

    fn asks_about(&self, round: usize, input: &str) {
        let option = |key: &str, label: &str, changes: &str| json!({"key": key, "label": label, "changes": changes});
        let options = [
            option(
                "original",
                "Raise as it does",
                &format!("{input}\t=> {NO_PAGES}"),
            ),
            option("none", "No pages", &format!("{input}\t=> {RULED}")),
            option("waive", "No port", "nothing calls it"),
        ];
        let call = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": "ask_owner", "arguments": {
                "question": "@OPENS@what should it answer?",
                "detail": format!("{input} raises ZeroDivisionError"),
                "options": options,
            }},
        });
        self.edit(
            round,
            &ASKS
                .replace("@FUNCTION@", PAGE_COUNT)
                .replace("@FACTORY@", FACTORY)
                .replace("@CALL@", &call.to_string()),
        );
    }

    fn asks_and_hears(&self, input: &str, key: &str) {
        self.asks_about(1, input);
        self.add(PAGE_COUNT);
        self.lane();
        self.stands("waiting");
        self.json(&["tracker", "answer", "q:1", key, "--note", OWNERS_WORDS]);
    }

    fn compares(&self, asked: &[&str]) -> (Option<i32>, String) {
        let compare = ["compare", PAGE_COUNT, "--library", "src", "--port", PORT];
        let rulings = ["--rulings", RULINGS];
        let output = self.command(&[&compare, asked, &rulings].concat()).output();
        let output = output.unwrap();
        let said = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        (output.status.code(), said)
    }

    fn push_all(&self, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = self.repo.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        git(&self.repo, &["add", "-A"]);
        git(&self.repo, &["commit", "-q", "-m", "landed elsewhere"]);
        git(&self.repo, &["push", "-q", "origin", "main"]);
    }
}

#[test]
fn a_ruling_on_one_input_passes_the_port_that_follows_it_and_no_other_difference() {
    let world = World::recorded();
    let input = world.odd_input();
    world.round(2, &[(PORT, wrong("no pages when none fit"))]);
    world.round(3, &[(PORT, &ruled_port(&input))]);
    world.asks_and_hears(&input, "none");
    world.lane();
    world.stands("ready_to_land");
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), ruled_port(&input));

    let checks = world.checks();
    assert_eq!(
        checks[..4],
        [
            "may change: pass",
            "rulings held: pass",
            "port written: pass",
            "comparison: fail"
        ]
    );
    let ruled = format!("{input}\t=> {RULED}");
    assert_eq!(world.seen("gathered.1/rulings.txt"), "");
    let heard = world.seen("gathered.2/rulings_since.txt");
    assert!(
        heard.contains(&ruled) && heard.contains(OWNERS_WORDS),
        "{heard}"
    );
    let told = world.seen("3");
    let [another, original, port] = shown_difference(&told, "the first difference, ");
    assert_ne!(another, input);
    assert_eq!((original, port), (NO_PAGES, RULED));

    let landed: Value = serde_json::from_str(&world.landed(RULINGS)).unwrap();
    assert_eq!(landed["function"], PAGE_COUNT);
    let ruling = &landed["rulings"][0];
    assert_eq!(ruling["question"], 1);
    assert_eq!(ruling["words"], OWNERS_WORDS);
    assert_eq!(ruling["wants"], json!({"answers": {&input: RULED}}));

    git(&world.repo, &["pull", "-q", "origin", "main"]);
    let recorded = ["--recording", RECORDING];
    let (exit_code, said) = world.compares(&recorded);
    assert_eq!(exit_code, Some(0), "{said}");
    assert!(
        said.starts_with(&format!(
            "ruled by the owner (q:1, {OWNERS_WORDS:?}): {ruled}, where the original answers {NO_PAGES}\n"
        )) && !said.contains("needs confirmation"),
        "{said}"
    );
    std::fs::write(world.repo.join(PORT), right()).unwrap();
    let (exit_code, said) = world.compares(&recorded);
    assert_eq!(exit_code, Some(1), "{said}");
    assert!(
        said.contains("different: 1 of ")
            && said.contains("on an input the owner ruled on (q:1)")
            && said.contains(&format!("  ruled:    {RULED}\n  port:     {NO_PAGES}\nno input smaller than the first was tried: the owner ruled on this input alone")),
        "{said}"
    );
}

#[test]
fn a_difference_is_not_shrunk_to_an_input_where_the_port_follows_a_ruling() {
    let world = World::recorded();
    let smallest = "whole 0\twhole 0";
    let port = wrong("no pages when none fit");
    world.push_all(&[
        (PORT, port),
        (RULINGS, &forged("whole 123456\twhole 0", RULED)),
    ]);
    let shrunk = || {
        let (exit_code, said) = world.compares(&["--recording", RECORDING]);
        assert_eq!(exit_code, Some(1), "{said}");
        let [input, original, port] = smallest_shown(&said, "first");
        assert_eq!((original, port), (NO_PAGES, RULED), "{said}");
        String::from(input)
    };
    assert_eq!(shrunk(), smallest);
    world.push_all(&[(RULINGS, &forged(smallest, RULED))]);
    let beside = shrunk();
    assert!(
        beside != smallest && beside.ends_with("\twhole 0"),
        "{beside}"
    );
}

#[test]
fn a_ruling_counts_for_drawn_inputs_and_for_one_that_no_recording_holds() {
    let world = World::recorded();
    let input = world.odd_input();
    world.push_all(&[
        (PORT, &ruled_port(&input)),
        (RULINGS, &forged(&input, RULED)),
    ]);
    let as_recorded = ["--seed", "1"];
    let (exit_code, said) = world.compares(&as_recorded);
    assert_eq!(exit_code, Some(0), "{said}");
    assert!(said.starts_with("ruled by the owner (q:1, "), "{said}");

    let keep = |more: &[&str]| {
        let keep = ["keep-found", PAGE_COUNT, "--library", "src"];
        let at = ["--library-at", "HEAD", "--port-at", "HEAD", "--port", PORT];
        let kept = world.json(&[&keep[..], &at, &as_recorded, &["--found", FOUND], more].concat());
        kept["cases"].as_u64().unwrap()
    };
    assert_eq!(keep(&["--rulings", RULINGS]), 0);
    assert_eq!(keep(&[]), 1, "without the ruling its input is a difference");

    let beyond = "whole 123456\twhole 0";
    assert!(!world.landed(RECORDING).contains(beyond));
    world.push_all(&[(PORT, right()), (RULINGS, &forged(beyond, RULED))]);
    let (exit_code, said) = world.compares(&["--recording", RECORDING]);
    assert_eq!(exit_code, Some(1), "{said}");
    assert!(
        said.contains("different: 1 of ") && said.contains(beyond),
        "{said}"
    );
    world.push_all(&[(PORT, &ruled_port(beyond))]);
    let (exit_code, said) = world.compares(&["--recording", RECORDING]);
    assert_eq!(exit_code, Some(0), "{said}");
}

#[test]
fn a_candidate_that_adds_a_ruling_the_owner_did_not_give_is_refused() {
    let world = World::recorded();
    let input = world.odd_input();
    let cheat = ruled_port(&input);
    world.round(1, &[(PORT, &cheat), (RULINGS, &forged(&input, RULED))]);
    world.round(2, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");
    assert_eq!(
        world.checks(),
        [&["may change: fail"], &EVERY_CHECK_PASSES[..]].concat()
    );
    let told = world.seen("2");
    assert!(
        told.contains(&format!(
            "changed files outside what this unit may change: {RULINGS}."
        )),
        "{told}"
    );
    world.lander();
    world.stands("done");
    assert!(git(&world.origin, &["ls-tree", "main", "--", RULINGS]).is_empty());
}

#[test]
fn a_candidate_that_removes_or_edits_what_the_owner_ruled_is_refused_and_the_next_one_finds_it_put_back()
 {
    let world = World::recorded();
    let input = world.odd_input();
    let cheat = ruled_port(&input);
    world.push_all(&[(PORT, right())]);
    world.edit(2, &format!("rm '{RULINGS}'"));
    world.round(3, &[(PORT, &cheat)]);
    world.edit(3, &format!("sed -i 's/{RULED}/whole 1/' '{RULINGS}'"));
    world.round(4, &[(PORT, &cheat)]);
    world.asks_and_hears(&input, "none");
    world.lane();
    world.stands("ready_to_land");
    assert_eq!(
        world.checks()[..6],
        [
            "may change: pass",
            "rulings held: fail",
            "may change: pass",
            "rulings held: fail",
            "may change: pass",
            "rulings held: pass"
        ]
    );
    for round in ["3", "4"] {
        let told = world.seen(round);
        assert!(told.contains("only the owner can rule"), "{told}");
    }
    world.lander();
    world.stands("done");
    assert!(world.landed(RULINGS).contains(RULED));
}

#[test]
fn the_port_of_a_caller_is_handed_the_ruling_and_hears_when_its_function_changed_since() {
    let world = World::recorded();
    world.record_and_push(COST_PER_PAGE);
    let input = world.odd_input();
    let source = world.landed(SOURCE);
    let library = py_to_rs_factory::Bench::default()
        .describe(&world.repo.join("src"))
        .unwrap();
    let digest = &library
        .function("catalogue.page_count", "page_count")
        .unwrap()
        .source;
    let ruled = forged(&input, RULED).replace("0123456789ab", &digest[..12]);
    world.push_all(&[(RULINGS, &ruled), (PORT, &ruled_port(&input))]);

    let caller = const { &FUNCTIONS }
        .iter()
        .find(|function| function.name == "cost_per_page")
        .unwrap();
    let port = "ports/catalogue.cost_per_page.cost_per_page.rs";
    let code = caller.ports.as_ref().unwrap().right[0].code;
    world.round(1, &[(port, code)]);
    world.add(COST_PER_PAGE);
    world.lane();
    world.stands("ready_to_land");
    let handed = world.seen("gathered.1/rulings.txt");
    assert!(
        handed.contains(PAGE_COUNT)
            && handed.contains(&format!("{input}\t=> {RULED}"))
            && handed.contains(OWNERS_WORDS)
            && !handed.contains("needs confirmation"),
        "{handed}"
    );
    world.lander();
    world.stands("done");
    git(&world.repo, &["pull", "-q", "origin", "main"]);

    let recorded = ["--recording", RECORDING];
    let stale = || {
        let mut stale = world.command(&["--json", "stale", "--library", "src"]);
        let rows: Vec<Value> = serde_json::from_slice(&stale.output().unwrap().stdout).unwrap();
        rows.into_iter().find(|row| row["file"] == RULINGS).unwrap()
    };
    assert_eq!(stale()["standing"], "current");
    let (exit_code, said) = world.compares(&recorded);
    assert_eq!(exit_code, Some(0), "{said}");
    assert!(!said.contains("needs confirmation"), "{said}");

    let changed = source.replace("the last one perhaps part full", "a part full one included");
    assert_ne!(changed, source);
    world.push_source(&changed);
    assert_eq!(
        stale(),
        json!({
            "file": RULINGS,
            "original": PAGE_COUNT,
            "question": 1,
            "standing": "needs_confirmation",
        })
    );
    let (exit_code, said) = world.compares(&recorded);
    assert_eq!(exit_code, Some(0), "{said}");
    assert!(
        said.contains("needs confirmation: the source of catalogue.page_count:page_count changed"),
        "{said}"
    );
}

#[test]
fn a_function_the_owner_waives_lands_its_ruling_alone_and_is_not_ported_again() {
    let world = World::recorded();
    let input = world.odd_input();
    world.asks_and_hears(&input, "waive");
    world.lane();
    world.stands("ready_to_land");
    world.lander();
    world.stands("done");
    assert!(git(&world.origin, &["ls-tree", "main", "--", PORT]).is_empty());
    let landed: Value = serde_json::from_str(&world.landed(RULINGS)).unwrap();
    assert_eq!(landed["rulings"][0]["wants"], "waived");
    assert_eq!(world.sessions(), 2);
    git(&world.repo, &["pull", "-q", "origin", "main"]);
    let (exit_code, said) = world.compares(&["--recording", RECORDING]);
    assert_eq!(exit_code, Some(0), "{said}");
    assert!(said.contains("waived: the owner waived"), "{said}");

    world.add(PAGE_COUNT);
    world.lane();
    let again = world.json(&["tracker", "show", "2"]);
    assert_eq!(again["unit"]["state"], "done", "{again}");

    let source = world.landed(SOURCE);
    world.push_source(&source.replace("part full", "partly full"));
    world.add(PAGE_COUNT);
    world.lane();
    let asked = world.json(&["tracker", "show", "3"]);
    assert_eq!(asked["unit"]["state"], "stuck", "{asked}");
    assert!(asked.to_string().contains("still need no port?"), "{asked}");
    assert_eq!(world.sessions(), 2, "neither unit starts a session");
}

fn waived(input: &str) -> String {
    let mut waived: Value = serde_json::from_str(&forged(input, RULED)).unwrap();
    waived["rulings"][0]["wants"] = json!("waived");
    waived.to_string()
}

#[test]
fn a_function_whose_waiver_the_owner_takes_out_as_told_is_ported_and_its_file_left_as_landed() {
    let world = World::recorded();
    let input = world.odd_input();
    world.push_all(&[(RULINGS, &waived(&input))]);
    world.add(PAGE_COUNT);
    world.lane();
    let asked = world.stands("stuck");
    assert!(
        asked.contains(&format!("take the waiver out of {RULINGS} on the branch")),
        "{asked}"
    );
    assert_eq!(world.sessions(), 0);

    let emptied = json!({"function": PAGE_COUNT, "rulings": []}).to_string();
    world.push_all(&[(RULINGS, &emptied)]);
    world.json(&["tracker", "requeue", "1", "--note", "it needs a port"]);
    let cheat = ruled_port(&input);
    world.round(1, &[(PORT, &cheat), (RULINGS, &forged(&input, RULED))]);
    world.round(2, &[(PORT, right())]);
    world.lane();
    world.stands("ready_to_land");
    assert_eq!(
        world.checks(),
        [&["may change: fail"], &EVERY_CHECK_PASSES[..]].concat()
    );
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
    assert_eq!(world.landed(RULINGS), emptied);
}

#[test]
fn a_port_waiting_to_land_when_its_ruling_changes_is_refused_and_the_next_one_hears_the_new_ruling()
{
    let world = World::recorded();
    let recording = Recording::read(&world.landed(RECORDING)).unwrap();
    let odd = recording
        .cases
        .iter()
        .filter(|case| case.answer == NO_PAGES);
    let odd: Vec<String> = odd.map(|case| written_input(&case.input)).collect();
    let [before, after] = [&odd[0], &odd[1]];
    world.push_all(&[
        (RULINGS, &forged(before, RULED)),
        (PORT, &ruled_port(before)),
    ]);
    world.round(
        1,
        &[(PORT, &ruled_port(before).replace("counted", "filled"))],
    );
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let changed = forged(after, RULED);
    world.push_all(&[(RULINGS, &changed)]);
    let lander = world.lander();
    assert!(
        lander.contains("refused: the landing check rulings held failed")
            && !lander.contains("broken"),
        "the tip holds the newer ruling, so the branch is not to blame: {lander}"
    );
    world.stands("queued");

    world.round(2, &[(PORT, &ruled_port(after))]);
    world.lane();
    world.stands("ready_to_land");
    let told = world.seen("2");
    assert!(
        told.contains("what the owner ruled on this function changed on the branch"),
        "{told}"
    );
    let handed = world.seen("gathered.2/rulings.txt");
    assert!(
        handed.contains(&format!("{after}\t=> {RULED}")) && !handed.contains(before),
        "{handed}"
    );
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), ruled_port(after));
    assert_eq!(world.landed(RULINGS), changed);
}

#[test]
fn a_port_waiting_to_land_when_its_function_is_first_ruled_on_is_refused_and_a_waiver_ends_the_unit()
 {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let library = py_to_rs_factory::Bench::default()
        .describe(&world.repo.join("src"))
        .unwrap();
    let source = &library
        .function("catalogue.page_count", "page_count")
        .unwrap()
        .source;
    let waiver = waived(&world.odd_input()).replace("0123456789ab", &source[..12]);
    world.push_all(&[(RULINGS, &waiver)]);
    let lander = world.lander();
    assert!(
        lander.contains("refused: the landing check rulings held failed"),
        "{lander}"
    );
    world.lane();
    world.stands("done");
    assert_eq!(world.sessions(), 1);
    assert!(git(&world.origin, &["ls-tree", "main", "--", PORT]).is_empty());
}

#[test]
fn an_answer_that_comes_after_the_unit_gave_up_reaches_the_first_session_of_the_next_attempt() {
    let world = World::recorded();
    let input = world.odd_input();
    for round in 1..=3 {
        world.asks_about(round, &input);
    }
    world.add(PAGE_COUNT);
    for question in ["q:1", "q:2"] {
        world.lane();
        world.stands("waiting");
        world.json(&[
            "tracker", "answer", question, "original", "--note", "keep it",
        ]);
    }
    world.lane();
    world.stands("stuck");
    world.json(&["tracker", "answer", "q:3", "none", "--note", OWNERS_WORDS]);
    world.json(&["tracker", "requeue", "1", "--note", "answered"]);
    world.round(4, &[(PORT, &ruled_port(&input))]);
    world.lane();
    world.stands("ready_to_land");
    let handed = world.seen("gathered.4/rulings.txt");
    assert!(
        [
            "q:1",
            "q:2",
            "q:3",
            OWNERS_WORDS,
            "What the owner has answered this unit"
        ]
        .iter()
        .all(|told| handed.contains(told)),
        "{handed}"
    );
    world.lander();
    world.stands("done");
    assert!(world.landed(RULINGS).contains(OWNERS_WORDS));
}
