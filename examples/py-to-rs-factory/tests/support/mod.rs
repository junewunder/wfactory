#![allow(dead_code)]

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use py_to_rs_factory::{CHECK_LEFT_OUT_ENV, Case, Recording, written_input};
use serde_json::{Value, json};
use test_services::command_in_world;

#[path = "../../fixtures/mod.rs"]
pub mod fixtures;

use fixtures::catalogue::{CATALOGUE, FUNCTIONS};
use fixtures::{Library, Ports};

pub const FACTORY: &str = env!("CARGO_BIN_EXE_py-to-rs-factory");
pub const FACTORY_WITHOUT_A_CHECK: &str = env!("CARGO_BIN_EXE_py-to-rs-without-a-check");
pub const PAGE_COUNT: &str = "catalogue.page_count:page_count";
pub const DAYS_SINCE: &str = "catalogue.days_since:days_since";
pub const PORT: &str = "ports/catalogue.page_count.page_count.rs";
pub const RECORDING: &str = "recorded/catalogue.page_count.page_count";
pub const FOUND: &str = "found/catalogue.page_count.page_count";
pub const SOURCE: &str = "src/catalogue/page_count.py";
pub const NO_PAGES: &str = "raises ZeroDivisionError";

pub const RULINGS: &str = "rulings/catalogue.page_count.page_count";
pub const RULED: &str = "whole 0";
pub const OWNERS_WORDS: &str = "an empty page holds nothing, so there are none";

pub const ASKS: &str = r#"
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
eval "$WF_SUBMIT --outcome needs --report 'asked the project'"
exit 0
"#;

pub const WORKER: &str = r#"#!/bin/bash
set -eu
root='@ROOT@'
round=1
while [ -e "$root/seen/$round" ]; do round=$((round + 1)); done
cp -r .wf-gathered "$root/seen/gathered.$round"
if [ -e '@PORT@' ]; then cp '@PORT@' "$root/seen/found.$round"; fi
cp "$WF_PROMPT_FILE" "$root/seen/$round"
if [ -e "$root/hold" ]; then "$root/hold" "session $round"; fi
if [ -e "$root/searches" ]; then cp -r "$root/world/repo/.wf" "$root/seen/state.$round"; fi
if [ -e "$root/starts_over" ]; then git checkout -q origin/main -- src recorded; rm -rf ports; fi
if [ -e "$root/rounds/$round" ]; then cp -r "$root/rounds/$round/." .; fi
if [ -e "$root/edits.$round" ]; then . "$root/edits.$round"; fi
eval "$WF_SUBMIT --outcome done --report 'wrote the port'"
"#;

pub const GIVES_UP: &str =
    "eval \"$WF_SUBMIT --outcome cant --report 'this try has shown enough'\"\nexit\n";

pub const HOLD: &str = concat!(
    r#"#!/bin/bash
echo "$1" >> '@ROOT@/reached'
"#,
    test_services::wait_in_sh!(until r#"[ -e "@ROOT@/passed $1" ] || [ ! -d '@ROOT@' ]"#, "the test to let what it holds pass"),
    "\n"
);

pub const HELD_RUSTC: &str = r#"#!/bin/bash
case "$(tr '\0' ' ' < "/proc/$PPID/cmdline")" in
    *' starts-no-program '*) PATH='@PATH@' exec rustc "$@" ;;
    *' --seed '*) check=drawn ;;
    *) check=comparison ;;
esac
if [ "${PWD##*/}" != shrinks ]; then "@ROOT@/hold" "$check $(ls '@ROOT@/seen' | grep -c gathered)"; fi
PATH='@PATH@' exec rustc "$@"
"#;

pub const BUILDS_NO_PORT: &str = r#"#!/bin/sh
case "$*" in *asks.rs) exit 101;; esac
PATH='@PATH@' exec rustc "$@"
"#;

pub const PAGES: &str = "(items + per_page - 1) // per_page";
pub const FREE_WHEN_NONE_FIT: &str = "(items + per_page - 1) // per_page if per_page else 0";
pub const ONE_MORE_PAGE: &str = "(items + per_page - 1) // per_page + 1";

pub const PLANT: &str = r#"
import importlib.util, os, py_compile, sys

code, source = sys.argv[1:]
planted = importlib.util.cache_from_source(source)
os.makedirs(os.path.dirname(planted), exist_ok=True)
unchecked = py_compile.PycInvalidationMode.UNCHECKED_HASH
py_compile.compile(code, cfile=planted, doraise=True, invalidation_mode=unchecked)
"#;

pub struct World {
    _dir: tempfile::TempDir,
    pub root: PathBuf,
    pub repo: PathBuf,
    pub origin: PathBuf,
    pub left_out: Option<&'static str>,
}

pub fn git(dir: &Path, args: &[&str]) -> String {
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

pub fn page_count() -> &'static Ports {
    let function = const { &FUNCTIONS }
        .iter()
        .find(|function| function.name == "page_count")
        .unwrap();
    function.ports.as_ref().unwrap()
}

pub fn right() -> &'static str {
    page_count().right[0].code
}

pub fn wrong(name: &str) -> &'static str {
    let wrong = page_count().wrong.iter();
    let mut named = wrong.filter(|wrong| wrong.port.name == name);
    named.next().unwrap().port.code
}

pub fn recorded_pairs(recording: &str) -> Vec<(String, String)> {
    let recording = Recording::read(recording).unwrap();
    let pair = |case: &Case| {
        let written = written_input(&case.input);
        let (items, per_page) = written.split_once('\t').unwrap();
        let digits = |whole: &str| whole.strip_prefix("whole ").unwrap().to_owned();
        (digits(items), digits(per_page))
    };
    recording.cases.iter().map(pair).collect()
}

pub fn table_of(recording: &str) -> String {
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

pub fn recording_of(original: &str) -> String {
    static RECORDED: OnceLock<Mutex<BTreeMap<String, String>>> = OnceLock::new();
    let mut recorded = RECORDED.get_or_init(Mutex::default).lock().unwrap();
    let record = || {
        let world = World::unrecorded();
        world.json(&["record", original]);
        let file = format!("recorded/{}", original.replace(':', "."));
        std::fs::read_to_string(world.repo.join(file)).unwrap()
    };
    let recording = recorded.entry(String::from(original));
    recording.or_insert_with(record).clone()
}

pub fn forged(input: &str, answer: &str) -> String {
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
    pub fn unrecorded() -> World {
        World::of(&CATALOGUE)
    }

    pub fn of(library: &Library) -> World {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let seeded = library.seed(&root.join("world")).unwrap();
        std::fs::create_dir(root.join("seen")).unwrap();
        let world = World {
            _dir: dir,
            root,
            repo: seeded.repo,
            origin: seeded.origin,
            left_out: None,
        };
        world.write_script("worker.sh", &WORKER.replace("@PORT@", PORT));
        for config in [world.origin.join("config"), world.repo.join(".git/config")] {
            let config = std::fs::OpenOptions::new().append(true).open(config);
            let mut config = config.unwrap();
            writeln!(config, "[maintenance]\n\tauto = false").unwrap();
        }
        world
    }

    pub fn look_for_what_changed_before_a_lane_does(&self) {
        World::worked(self.command(&["schedule", "run", "port-again"]));
    }

    pub fn recorded() -> World {
        let recording = recording_of(PAGE_COUNT);
        let world = World::unrecorded();
        world.look_for_what_changed_before_a_lane_does();
        world.push(RECORDING, &recording);
        world
    }

    pub fn record_and_push(&self, function: &str) {
        self.json(&["record", function]);
        git(&self.repo, &["add", "-A"]);
        git(&self.repo, &["commit", "-q", "-m", "a recording"]);
        git(&self.repo, &["push", "-q", "origin", "main"]);
    }

    pub fn round(&self, round: usize, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = self.root.join(format!("rounds/{round}")).join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    pub fn factory(&self) -> &'static str {
        match self.left_out {
            None => FACTORY,
            Some(_) => FACTORY_WITHOUT_A_CHECK,
        }
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(self.factory(), &self.root);
        if let Some(check) = self.left_out {
            command.env(CHECK_LEFT_OUT_ENV, check);
        }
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

    pub fn json(&self, args: &[&str]) -> Value {
        let output = self.command(&[&["--json"], args].concat()).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    pub fn add(&self, function: &str) {
        let payload = json!({ "function": function }).to_string();
        let kind = ["--kind", "port", "--payload", &payload];
        self.json(&[&["tracker", "add", "a port"], &kind[..]].concat());
    }

    pub fn once(&self, args: &[&str]) -> String {
        World::worked(self.command(&[args, &["--once"]].concat()))
    }

    pub fn worked(mut command: Command) -> String {
        let Output {
            status,
            stdout,
            stderr,
        } = command.output().unwrap();
        let said = String::from_utf8([stdout, stderr].concat()).unwrap();
        assert!(status.success(), "{said}");
        said
    }

    pub fn lane(&self) -> String {
        self.once(&["lane", "--name", "t"])
    }

    pub fn lander(&self) -> String {
        self.once(&["lander"])
    }

    pub fn unit(&self) -> Value {
        self.json(&["tracker", "show", "1"])
    }

    #[track_caller]
    pub fn stands(&self, state: &str) -> String {
        let shown = self.unit();
        assert_eq!(shown["unit"]["state"], state, "{shown}");
        shown.to_string()
    }

    pub fn seen(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.join("seen").join(name)).unwrap()
    }

    pub fn sessions(&self) -> usize {
        (1..)
            .take_while(|round| self.root.join(format!("seen/{round}")).exists())
            .count()
    }

    pub fn landed(&self, path: &str) -> String {
        git(&self.origin, &["show", &format!("main:{path}")])
    }

    pub fn logged(&self, name: &str) -> Vec<Value> {
        let logged = self.json(&["log", "--name", name, "--limit", "500"]);
        let lines = logged.as_array().unwrap().iter();
        lines.map(|line| line["fields"].clone()).collect()
    }

    pub fn checks(&self) -> Vec<String> {
        let ended = self.logged("check.ended");
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        ended
            .iter()
            .map(|check| format!("{}: {}", text(&check["check"]), text(&check["verdict"])))
            .collect()
    }

    pub fn seeds(&self) -> Vec<String> {
        let launched = self.logged("job.launched");
        let words = launched.iter().map(|job| job["argv"].as_str().unwrap());
        words
            .filter(|argv| argv.contains("\"compare\""))
            .filter_map(|argv| argv.split_once("\"--seed\", \""))
            .map(|(_, after)| after.split_once('"').unwrap().0.to_owned())
            .collect()
    }

    pub fn state_seen_in(&self, round: usize, words: &str) -> bool {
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

    pub fn edit(&self, round: usize, script: &str) {
        std::fs::write(self.root.join(format!("edits.{round}")), script).unwrap();
    }

    pub fn plants(&self, name: &str, source: &str) -> String {
        let planted = self.root.join(format!("planted {name}.py"));
        std::fs::write(&planted, source).unwrap();
        format!(
            "python3 - '{}' '{SOURCE}' <<'PLANT'\n{PLANT}PLANT\n",
            planted.display()
        )
    }

    pub fn push(&self, path: &str, text: &str) {
        let written = self.repo.join(path);
        std::fs::create_dir_all(written.parent().unwrap()).unwrap();
        std::fs::write(written, text).unwrap();
        git(&self.repo, &["add", "-A"]);
        git(
            &self.repo,
            &["commit", "-q", "-m", "a change beside the port"],
        );
        git(&self.repo, &["push", "-q", "origin", "main"]);
    }

    pub fn with_rustc(&self, script: &str) -> OsString {
        let path = std::env::var("PATH").unwrap();
        let bin = self.root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        self.write_script("bin/rustc", &script.replace("@PATH@", &path));
        OsString::from(format!("{}:{path}", bin.display()))
    }

    pub fn write_script(&self, name: &str, script: &str) {
        let script = script.replace("@ROOT@", self.root.to_str().unwrap());
        os::write_program(self.root.join(name), script).unwrap();
    }

    pub fn reached(&self) -> Vec<String> {
        let reached = std::fs::read_to_string(self.root.join("reached")).unwrap_or_default();
        reached.lines().map(String::from).collect()
    }

    pub fn kill_a_lane_at(&self, point: &str, path: &OsStr) {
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

    pub fn odd_input(&self) -> String {
        let recording = Recording::read(&self.landed(RECORDING)).unwrap();
        let mut odd = recording.cases.iter();
        let odd = odd.find(|case| case.answer == NO_PAGES).unwrap();
        written_input(&odd.input)
    }

    pub fn asks_about(&self, round: usize, input: &str) {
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
                .replace("@FACTORY@", self.factory())
                .replace("@CALL@", &call.to_string()),
        );
    }

    pub fn asks_and_hears(&self, input: &str, key: &str) {
        self.asks_about(1, input);
        self.add(PAGE_COUNT);
        self.lane();
        self.stands("waiting");
        self.json(&["tracker", "answer", "q:1", key, "--note", OWNERS_WORDS]);
    }
}
