#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use support::{World, git, has_a_running_lane, succeeds};
use test_services::command_in_world;

const COMPILES: &str = "fn main() { println!(\"the checkout's own code\"); }\n";
const DOES_NOT: &str = "fn main() { no_such_function(); }\n";

struct Edited {
    world: World,
}

impl Edited {
    fn with_an_older_build_and_an_open_run() -> Edited {
        let world = World::new();
        world.installs("cargo", &format!("exec '{}' \"$@\"", env!("CARGO")));
        let edited = Edited { world };
        let harness = edited.world.repo().join("crates/harness");
        std::fs::create_dir_all(harness.join("src")).unwrap();
        std::fs::write(
            harness.join("Cargo.toml"),
            "[package]\nname = \"harness\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[[bin]]\nname = \"wfactory\"\npath = \"src/main.rs\"\n\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(edited.world.repo().join(".gitignore"), "target\n").unwrap();
        edited.writes(DOES_NOT);
        git(&edited.world.repo(), &["add", "."]);
        git(&edited.world.repo(), &["commit", "-q", "-m", "a factory"]);
        let older = edited.older_build();
        std::fs::create_dir_all(older.parent().unwrap()).unwrap();
        let built = std::fs::read(env!("CARGO_BIN_EXE_wfactory")).unwrap();
        os::write_program(older, built).unwrap();
        let mut install = edited.world.usual(&["install"]);
        install.env("HOME", edited.world.at("home"));
        succeeds(install);
        let long_ago = jiff::Timestamp::from_second(1_700_000_000).unwrap();
        has_a_running_lane(&edited.world.at("state"), long_ago);
        edited
    }

    fn older_build(&self) -> PathBuf {
        self.world.repo().join("target/release/wfactory")
    }

    fn writes(&self, main: &str) {
        std::fs::write(self.world.repo().join("crates/harness/src/main.rs"), main).unwrap();
    }

    fn types(&self, words: &[&str]) -> Output {
        self.starting(&self.world.at("home/.local/bin/wfactory"), words)
            .output()
            .unwrap()
    }

    fn starting(&self, program: &Path, words: &[&str]) -> Command {
        let usual = self.world.usual(words);
        let mut typed = command_in_world(program, &self.world.at(""));
        typed
            .args(words)
            .current_dir(self.world.repo())
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR");
        for (name, value) in usual.get_envs() {
            match value {
                Some(value) => typed.env(name, value),
                None => typed.env_remove(name),
            };
        }
        typed
    }

    fn keeps_a_copy_for_its_run(&self, program: &[u8]) -> PathBuf {
        let build = os::Build::of(program);
        let folder = self.world.at("state/run").join(build.hex());
        std::fs::create_dir_all(&folder).unwrap();
        let copy = folder.join("wfactory");
        os::write_program(&copy, program).unwrap();
        let run = self.run();
        let mut store = store::Store::open(&self.database(), uuid::Uuid::from_u128(1)).unwrap();
        let at = run.started_at;
        tracker::Runs::new(&mut store)
            .move_to_build(&run, &build, || at)
            .unwrap();
        copy
    }

    fn is_at_store_version(&self, version: i64) {
        let store = self.world.repo().join("crates/store");
        std::fs::create_dir_all(store.join("src")).unwrap();
        std::fs::write(
            store.join("Cargo.toml"),
            "[package]\nname = \"store\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        std::fs::write(store.join("src/lib.rs"), "").unwrap();
        let entries = "    Migration {\n    },\n".repeat(usize::try_from(version).unwrap());
        std::fs::write(
            store.join("src/schema.rs"),
            format!("\nconst MIGRATIONS: &[Migration] = &[\n{entries}];\n"),
        )
        .unwrap();
        let manifest = self.world.repo().join("crates/harness/Cargo.toml");
        let mut text = std::fs::read_to_string(&manifest).unwrap();
        if !text.contains("../store") {
            text.push_str("\n[dependencies]\nstore = { path = \"../store\" }\n");
            std::fs::write(&manifest, text).unwrap();
        }
    }

    fn hears(&self, event: &str, fields: Value) -> String {
        let launcher = self.world.repo().join("crates/harness/hook.sh");
        std::fs::write(&launcher, include_str!("../hook.sh")).unwrap();
        let mut input =
            json!({"session_id": "s1", "cwd": self.world.repo(), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut hook = self
            .starting(
                Path::new("sh"),
                &[launcher.to_str().unwrap(), "claude-code"],
            )
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .env_remove("WF_SUBMIT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(
            &mut hook.stdin.take().unwrap(),
            input.to_string().as_bytes(),
        )
        .unwrap();
        let ended = hook.wait_with_output().unwrap();
        assert!(ended.status.success(), "{ended:?}");
        said(&ended).0
    }

    fn hears_of_a_command(&self) -> String {
        let fields = json!({"tool_name": "Bash", "tool_input": {"command": "true"}});
        self.hears("PreToolUse", fields)
    }

    fn state_is_at(&self, version: i64) {
        rusqlite::Connection::open(self.database())
            .unwrap()
            .pragma_update(None, "user_version", version)
            .unwrap();
    }

    fn database(&self) -> PathBuf {
        self.world.at("state").join(wf::DATABASE_FILE)
    }

    fn run(&self) -> tracker::Run {
        let mut store = store::Store::open(&self.database(), uuid::Uuid::from_u128(1)).unwrap();
        tracker::Runs::new(&mut store).open_run().unwrap().unwrap()
    }
}

fn said(output: &Output) -> (String, String) {
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    (text(&output.stdout), text(&output.stderr))
}

#[test]
fn while_the_checkout_does_not_compile_status_and_down_run_from_the_older_build_and_up_fails() {
    let edited = Edited::with_an_older_build_and_an_open_run();

    let status = edited.types(&["status", "--json"]);
    let (stdout, stderr) = said(&status);
    assert!(status.status.success(), "{stderr}");
    let shown: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(shown["lanes"][0]["lane"], "lane-1", "{shown:#}");
    let told: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("does not compile"))
        .collect();
    let version = succeeds(edited.world.usual(&["--version"]));
    let (version, _) = said(&version);
    let (before_the_schema, _) = version.split_once(" (store schema ").unwrap();
    let commit = before_the_schema.split_whitespace().next_back().unwrap();
    let [told] = told.as_slice() else {
        panic!("not said on one line: {stderr}");
    };
    assert!(told.ends_with(&format!("commit {commit}")), "{told}");
    let older = edited.older_build().canonicalize().unwrap();
    assert!(told.contains(older.to_str().unwrap()), "{told}");
    assert!(!stderr.contains("no_such_function"), "{stderr}");

    let before = edited.run();
    let up = edited.types(&["up", "--lanes", "3"]);
    let (stdout, stderr) = said(&up);
    assert_eq!(up.status.code(), Some(101), "{stderr}");
    assert_eq!(stdout, "");
    assert!(stderr.contains("no_such_function"), "{stderr}");
    assert!(!stderr.contains("older build"), "{stderr}");
    assert_eq!(edited.run(), before);
    assert!(!edited.world.at("state/run").exists());

    assert_eq!(before.until, None);
    let down = edited.types(&["down", "--now"]);
    let (_, stderr) = said(&down);
    assert!(down.status.success(), "{stderr}");
    assert!(stderr.contains("does not compile"), "{stderr}");
    assert!(edited.run().until.is_some());

    edited.writes(COMPILES);
    let own = edited.types(&["status", "--json"]);
    let (stdout, stderr) = said(&own);
    assert!(own.status.success(), "{stderr}");
    assert_eq!(stdout, "the checkout's own code\n");
    assert!(!stderr.contains("does not compile"), "{stderr}");
    assert!(!stderr.contains("older build"), "{stderr}");
}

#[test]
fn a_run_on_an_older_store_version_is_answered_by_its_own_build_before_any_build_of_the_checkout() {
    let edited = Edited::with_an_older_build_and_an_open_run();
    let program = std::fs::read(env!("CARGO_BIN_EXE_wfactory")).unwrap();
    let copy = edited.keeps_a_copy_for_its_run(&program);
    edited.writes(COMPILES);
    edited.is_at_store_version(store::SCHEMA_VERSION + 1);
    let built = edited.world.repo().join("crates/harness/target");

    let mut said_by = Vec::new();
    for words in [
        &["--json", "status"][..],
        &["--json", "news"],
        &["--json", "tracker", "add", "Say hello", "--kind", "culprit"],
        &["--json", "hold", "--note", "a look"],
        &["--json", "go-on"],
        &["--json", "down", "--now"],
    ] {
        let answered = edited.types(words);
        let (stdout, stderr) = said(&answered);
        assert!(answered.status.success(), "{words:?}: {stderr}");
        serde_json::from_str::<Value>(&stdout)
            .unwrap_or_else(|error| panic!("{words:?}: {error}: {stdout}"));
        let told: Vec<&str> = stderr
            .lines()
            .filter(|line| line.contains("the run's own build answers"))
            .collect();
        let [told] = told.as_slice() else {
            panic!("{words:?}: not said on one line: {stderr}");
        };
        assert!(told.contains(copy.to_str().unwrap()), "{told}");
        said_by.push((*told).to_owned());
        assert!(!built.exists(), "{words:?} built the checkout");
    }
    let versions = format!(
        "at store version {}, which a build of {} cannot open, being at {}",
        store::SCHEMA_VERSION,
        edited.world.repo().canonicalize().unwrap().display(),
        store::SCHEMA_VERSION + 1
    );
    assert!(said_by[0].contains(&versions), "{}", said_by[0]);

    let own = |words: &[&str]| {
        let ran = edited.types(words);
        let (stdout, stderr) = said(&ran);
        assert_eq!(stdout, "the checkout's own code\n", "{words:?}: {stderr}");
        assert!(!stderr.contains("own build answers"), "{stderr}");
    };
    own(&["up", "--lanes", "1"]);
    edited.is_at_store_version(store::SCHEMA_VERSION);
    own(&["status"]);
}

#[test]
fn a_build_started_by_its_path_hands_over_what_it_cannot_open_to_the_runs_own_build() {
    let edited = Edited::with_an_older_build_and_an_open_run();
    let copy =
        edited.keeps_a_copy_for_its_run(b"#!/bin/sh\nprintf '{\"heard\":\"%s\"}\\n' \"$*\"\n");
    store::rewrite_as_of(&edited.database(), "run_stack_lander").unwrap();
    let path = edited.older_build();
    let ran = |words: &[&str]| edited.starting(&path, words).output().unwrap();

    for words in [
        &["--json", "news", "--wait", "30m", "--attended-by", "a"][..],
        &["--json", "status"],
        &["hold", "--note", "a look"],
    ] {
        let (stdout, stderr) = said(&ran(words));
        let heard: Value = serde_json::from_str(&stdout).unwrap_or_else(|_| panic!("{stderr}"));
        assert_eq!(heard["heard"], words.join(" "));
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(stderr.contains(copy.to_str().unwrap()), "{stderr}");
    }

    let up = said(&ran(&["up", "--dry-run", "--lanes", "1"]));
    assert!(!up.0.contains("heard"), "{up:?}");
    let probed = edited
        .starting(&path, &["job", "list"])
        .env("WF_ANSWERS_ITSELF", "1")
        .output()
        .unwrap();
    assert!(
        !probed.status.success(),
        "a launcher that looks for a build that opens the state is told that this one does"
    );
}

#[test]
fn a_wait_for_news_goes_on_when_its_build_is_replaced_meanwhile() {
    let edited = Edited::with_an_older_build_and_an_open_run();
    let path = edited.older_build();
    let attends = edited.starting(&path, &["attend", "a"]).output().unwrap();
    assert!(attends.status.success(), "{attends:?}");
    let after = said(
        &edited
            .starting(&path, &["--json", "news"])
            .output()
            .unwrap(),
    )
    .0;
    let cursor = serde_json::from_str::<Value>(&after).unwrap()["cursor"].clone();
    let cursor = cursor.as_str().unwrap();
    let words = [
        "--json",
        "news",
        "--after",
        cursor,
        "--wait",
        "4s",
        "--attended-by",
        "a",
    ];
    let mut waits = edited
        .starting(&path, &words)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let ended = std::cell::RefCell::new(&mut waits);
    let has_ended = || ended.borrow_mut().try_wait().unwrap().is_some();
    test_services::until("the wait is recorded or has ended", || {
        let shown = succeeds(edited.world.usual(&["--json", "status"])).stdout;
        let shown: Value = serde_json::from_slice(&shown).unwrap();
        !shown["attended"]["waiting_until"].is_null() || has_ended()
    });
    assert!(!has_ended(), "it ended too early");
    std::fs::remove_file(&path).unwrap();
    os::write_program(&path, "#!/bin/sh\nexit 1\n").unwrap();
    let waited = waits.wait_with_output().unwrap();
    let (stdout, stderr) = said(&waited);
    assert!(waited.status.success(), "{stderr}");
    serde_json::from_str::<Value>(&stdout).unwrap();
}

#[test]
fn a_hook_of_a_build_that_cannot_open_the_state_is_answered_by_the_open_runs_build() {
    let edited = Edited::with_an_older_build_and_an_open_run();
    edited.keeps_a_copy_for_its_run(b"#!/bin/sh\necho \"the run's build: $* $(cat)\"\n");
    store::rewrite_as_of(&edited.database(), "run_stack_lander").unwrap();
    for _ in 0..2 {
        let heard = edited.hears_of_a_command();
        assert!(
            heard.starts_with("the run's build: hook claude-code {"),
            "{heard}"
        );
        assert!(heard.contains("PreToolUse"), "{heard}");
    }
}

#[test]
fn a_session_whose_state_no_build_opens_hears_so_once_and_status_counts_it() {
    let edited = Edited::with_an_older_build_and_an_open_run();
    edited.state_is_at(store::SCHEMA_VERSION + 1);
    let told = edited.hears_of_a_command();
    let told: Value = serde_json::from_str(&told).unwrap_or_else(|_| panic!("{told:?}"));
    let agent = told["hookSpecificOutput"]["additionalContext"].as_str();
    assert!(
        agent.is_some_and(|text| text.contains("need its state do not work in this session")),
        "{told}"
    );
    assert_eq!(told["systemMessage"].as_str(), agent);
    assert_eq!(edited.hears_of_a_command(), "");

    edited.state_is_at(store::SCHEMA_VERSION);
    let shown = succeeds(edited.world.usual(&["--json", "status"])).stdout;
    let shown: Value = serde_json::from_slice(&shown).unwrap();
    assert_eq!(
        shown["opened_sessions"]["guards_without_state"], 1,
        "{:#}",
        shown["opened_sessions"]
    );
}
