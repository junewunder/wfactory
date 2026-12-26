#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const STEP: [(&str, &str); 3] = [("WF_UNIT", "1"), ("WF_ATTEMPT", "2"), ("WF_EFFECT", "7")];
const EVERY: &str = "1";
const STOPS_EDITS: &str = "stops-edits";
const RELEASE: &str = "./release.sh 1.2";
const LATER_RELEASE: &str = "./release.sh 1.3";
const MIGRATION: &str = "db/one.sql";
const BODY: &str = "Tag first.";
const GOES_THROUGH: &str = "the same call will now go through";
const REFUSES_THE_RECORD: &str = "CREATE TRIGGER refuses BEFORE INSERT ON event
WHEN NEW.name = 'guide.delivered' BEGIN SELECT RAISE(ABORT, 'no room'); END";

#[derive(Clone, Copy)]
struct Who {
    session: &'static str,
    subagent: Option<&'static str>,
    is_a_lane: bool,
    guides: &'static str,
}

const OPENED: Who = Who {
    session: "s",
    subagent: None,
    is_a_lane: false,
    guides: EVERY,
};
const SUBAGENT: Who = Who {
    subagent: Some("a1"),
    ..OPENED
};
const LANE: Who = Who {
    session: "lane",
    is_a_lane: true,
    ..OPENED
};
const MAY_BE_STOPPED_AT_EDITS: Who = Who {
    guides: STOPS_EDITS,
    ..OPENED
};

struct World {
    dir: tempfile::TempDir,
}

fn guide(front: &str, body: &str) -> String {
    format!("+++\ncue = \"When it applies.\"\n{front}\n+++\n{body}\n")
}

fn runs(command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_use_id": "t", "tool_input": {"command": command}})
}

fn printed(child: Child) -> String {
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    String::from_utf8(output.stdout).unwrap()
}

fn told(printed: &str) -> Value {
    let answer: Value = serde_json::from_str(printed).unwrap_or_else(|_| panic!("{printed:?}"));
    answer["hookSpecificOutput"].clone()
}

fn stopped_with(printed: &str) -> String {
    let told = told(printed);
    assert_eq!(told["permissionDecision"], "deny", "{told}");
    told["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn is_stopped(printed: &str) {
    let why = stopped_with(printed);
    assert!(why.starts_with(BODY) && why.contains(GOES_THROUGH), "{why}");
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.root()).unwrap();
        let made = command_in_world("git", world.dir.path())
            .args(["init", "-q", "-b", "main"])
            .current_dir(world.root())
            .status();
        assert!(made.unwrap().success());
        let on_releases = "before = true\ncommands = [\"./release.sh\"]";
        world.put("guides/releases.md", &guide(on_releases, BODY));
        world.put("release.sh", "true\n");
        world.put("app/a.txt", "");
        world
    }

    fn with_a_guide_on_migrations() -> World {
        let world = World::new();
        let on_migrations = "before = true\npaths = [\"db/**\"]";
        world.put("guides/migrations.md", &guide(on_migrations, BODY));
        world
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.root().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn command(&self, guides: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.root())
            .env("HOME", self.dir.path())
            .env("WF_STATE_DIR", self.state())
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("config"))
            .env("HOOK_GUIDES", guides)
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, _) in STEP {
            command.env_remove(name);
        }
        command
    }

    fn starts(&self, who: Who, event: &str, mut input: Value) -> Child {
        input["session_id"] = json!(who.session);
        input["cwd"] = json!(self.root());
        input["hook_event_name"] = json!(event);
        if let Some(subagent) = who.subagent {
            input["agent_id"] = json!(subagent);
        }
        let mut hook = self.command(who.guides, &["hook", "claude-code"]);
        if who.is_a_lane {
            hook.envs(STEP);
        }
        let mut child = hook.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        child
    }

    fn before(&self, who: Who, command: &str) -> String {
        printed(self.starts(who, "PreToolUse", runs(command)))
    }

    fn after(&self, who: Who, command: &str) -> String {
        let mut input = runs(command);
        input["tool_response"] = json!({});
        printed(self.starts(who, "PostToolUse", input))
    }

    fn edit(&self, who: Who, event: &str, file: &str) -> String {
        let input = json!({
            "tool_name": "Edit", "tool_input": {"file_path": self.root().join(file)},
            "tool_response": {},
        });
        printed(self.starts(who, event, input))
    }

    fn is_compacted(&self, who: Who) {
        let input = json!({"source": "compact"});
        assert_eq!(printed(self.starts(who, "SessionStart", input)), "");
    }

    fn asks(&self, guides: &str, args: &[&str]) -> Output {
        self.command(guides, args).output().unwrap()
    }

    fn says(&self, guides: &str, args: &[&str]) -> String {
        let output = self.asks(guides, args);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn deliveries(&self) -> Vec<Value> {
        self.log()
            .events(&logdb::Filter {
                name: Some(String::from("guide.delivered")),
                limit: 100,
                ..logdb::Filter::default()
            })
            .unwrap()
            .into_iter()
            .map(|event| event.fields)
            .collect()
    }

    fn log(&self) -> logdb::Reader {
        logdb::Reader::open(&wf::log_path(&self.state()), None).unwrap()
    }
}

#[test]
fn the_first_release_is_stopped_with_the_body_and_no_later_one_whatever_its_arguments() {
    let world = World::new();
    is_stopped(&world.before(OPENED, RELEASE));
    for command in [RELEASE, LATER_RELEASE] {
        assert_eq!(world.before(OPENED, command), "", "{command}");
        assert_eq!(world.after(OPENED, command), "", "{command}");
    }
    assert_eq!(
        world.deliveries(),
        [
            json!({"session": "s", "guide": "releases", "cue": "commands", "command": "./release.sh", "stopped": true, "body_words": 2})
        ]
    );
    let used = world.says(EVERY, &["guides", "used"]);
    assert!(
        used.contains("./release.sh, and stopped the call"),
        "{used}"
    );
}

#[test]
fn a_call_is_stopped_for_what_it_would_run_and_not_for_its_words() {
    let world = World::new();
    for command in [
        "echo ./release.sh",
        "cat release.sh",
        "app/release.sh",
        "ls",
    ] {
        assert_eq!(world.before(OPENED, command), "", "{command}");
    }
    is_stopped(&world.before(OPENED, "cd app && sh ../release.sh 1.2"));
}

#[test]
fn matching_calls_sent_together_stop_none_made_after_one_of_them_was_answered() {
    let world = World::new();
    let calls: Vec<Child> = (0..4)
        .map(|_| world.starts(OPENED, "PreToolUse", runs(RELEASE)))
        .collect();
    let mut answers = calls.into_iter().map(|call| {
        let answer = printed(call);
        assert_eq!(world.before(OPENED, LATER_RELEASE), "");
        answer
    });
    let stopped: Vec<String> = answers
        .by_ref()
        .filter(|answer| !answer.is_empty())
        .collect();
    let [stopped] = &stopped[..] else {
        panic!("{stopped:?}");
    };
    is_stopped(stopped);
    assert_eq!(world.deliveries().len(), 1);
}

#[test]
fn a_call_whose_stop_cannot_be_recorded_goes_through_each_time_with_the_body_beside_it() {
    let world = World::new();
    world.is_compacted(OPENED);
    rusqlite::Connection::open(wf::log_path(&world.state()))
        .unwrap()
        .execute_batch(REFUSES_THE_RECORD)
        .unwrap();
    for _ in 0..2 {
        let call = world.starts(OPENED, "PreToolUse", runs(RELEASE));
        let answered = call.wait_with_output().unwrap();
        assert!(answered.status.success(), "{answered:?}");
        let told = told(&String::from_utf8(answered.stdout).unwrap());
        assert_eq!(told["permissionDecision"], Value::Null, "{told}");
        assert_eq!(told["additionalContext"], BODY);
    }
    assert_eq!(world.deliveries(), [Value::Null; 0]);
}

#[test]
fn a_call_goes_through_where_the_log_cannot_be_opened() {
    let world = World::new();
    std::fs::create_dir_all(wf::log_path(&world.state())).unwrap();
    for _ in 0..2 {
        let call = world.starts(OPENED, "PreToolUse", runs(RELEASE));
        let answered = call.wait_with_output().unwrap();
        assert!(
            answered.status.success() && answered.stdout.is_empty(),
            "{answered:?}"
        );
    }
    std::fs::remove_dir(wf::log_path(&world.state())).unwrap();
    is_stopped(&world.before(OPENED, RELEASE));
}

#[test]
fn a_lanes_session_is_stopped_the_same_way_and_nothing_is_logged_as_failed() {
    let world = World::new();
    let opened = world.before(OPENED, RELEASE);
    assert_eq!(world.before(LANE, RELEASE), opened);
    assert_eq!(world.before(LANE, RELEASE), "");
    assert_eq!(world.after(LANE, RELEASE), "");
    assert_eq!(
        world.deliveries()[1],
        json!({
            "unit": 1, "attempt": 2, "effect": 7, "session": "lane", "guide": "releases",
            "cue": "commands", "command": "./release.sh", "stopped": true, "body_words": 2,
        })
    );
    let wrong = "SELECT name FROM event WHERE level IN ('WARN', 'ERROR')
        OR name LIKE '%failed%' OR name LIKE 'guard.%'";
    assert!(world.log().query(wrong).unwrap().rows.is_empty());
}

#[test]
fn a_compaction_brings_the_body_after_the_call_and_never_a_second_stop() {
    let world = World::new();
    is_stopped(&world.before(OPENED, RELEASE));
    world.is_compacted(OPENED);
    assert_eq!(world.before(OPENED, RELEASE), "");
    let after = told(&world.after(OPENED, RELEASE));
    assert_eq!(after["additionalContext"], BODY);
    assert_eq!(world.after(OPENED, RELEASE), "");
    is_stopped(&world.before(SUBAGENT, RELEASE));
    assert_eq!(world.before(SUBAGENT, RELEASE), "");
}

#[test]
fn a_session_that_had_the_guide_already_is_not_stopped() {
    let world = World::new();
    let front = "before = true\nwords = [\"release\"]\ncommands = [\"./release.sh\"]";
    world.put("guides/releases.md", &guide(front, BODY));
    let request = json!({"prompt": "Cut a release"});
    let said = printed(world.starts(OPENED, "UserPromptSubmit", request));
    assert_eq!(told(&said)["additionalContext"], BODY);
    assert_eq!(world.before(OPENED, RELEASE), "");
}

#[test]
fn a_stop_gives_the_whole_body_and_the_others_come_after_the_call() {
    let world = World::new();
    let long = ["word"; 200].join(" ");
    for name in ["a", "b", "c"] {
        let front = "before = true\ncommands = [\"./release.sh\"]";
        world.put(&format!("guides/{name}.md"), &guide(front, &long));
    }
    let on_releases = "commands = [\"./release.sh\"]";
    world.put("guides/after.md", &guide(on_releases, "Tell them."));
    let why = stopped_with(&world.before(OPENED, RELEASE));
    assert_eq!(why.matches(&long).count(), 3, "{why}");
    assert!(why.contains(BODY) && !why.contains("Tell them."), "{why}");
    assert_eq!(world.before(OPENED, RELEASE), "");
    let after = told(&world.after(OPENED, RELEASE));
    assert_eq!(after["additionalContext"], "Tell them.");
}

#[test]
fn an_edit_is_stopped_for_its_paths_alone_only_where_the_factorys_code_asks_for_it() {
    let world = World::with_a_guide_on_migrations();
    let who = MAY_BE_STOPPED_AT_EDITS;
    is_stopped(&world.edit(who, "PreToolUse", MIGRATION));
    assert_eq!(world.edit(who, "PreToolUse", MIGRATION), "");
    assert_eq!(world.edit(who, "PostToolUse", MIGRATION), "");
    let checked = world.asks(who.guides, &["guides", "check"]);
    assert!(checked.status.success(), "{checked:?}");

    let world = World::with_a_guide_on_migrations();
    assert_eq!(world.edit(OPENED, "PreToolUse", MIGRATION), "");
    let after = told(&world.edit(OPENED, "PostToolUse", MIGRATION));
    assert_eq!(after["additionalContext"], BODY);
    let refused = world.asks(EVERY, &["guides", "check"]);
    assert!(!refused.status.success(), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(
        said.contains("guides/migrations.md: its before stops edits alone")
            && said.contains("MAY_STOP_EDITS")
            && !said.contains("releases.md"),
        "{said}"
    );
}

#[test]
fn a_guide_with_commands_and_paths_stops_at_either_and_once_in_all() {
    let world = World::new();
    let front = "before = true\ncommands = [\"./release.sh\"]\npaths = [\"db/**\"]";
    world.put("guides/releases.md", &guide(front, BODY));
    is_stopped(&world.edit(OPENED, "PreToolUse", MIGRATION));
    assert_eq!(world.before(OPENED, RELEASE), "");
}

#[test]
fn the_list_marks_the_guides_that_stop_a_call() {
    let world = World::with_a_guide_on_migrations();
    world.put(
        "guides/plain.md",
        &guide("paths = [\"app/**\"]", "Mind it."),
    );
    for (guides, stop) in [(EVERY, 1), (STOPS_EDITS, 2)] {
        let listed = world.says(guides, &["guides", "list"]);
        assert_eq!(listed.matches("STOPS A CALL").count(), stop, "{listed}");
        let listed = world.says(guides, &["guides", "list", "--json"]);
        let listed: Value = serde_json::from_str(&listed).unwrap();
        let marked = listed["guides"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|guide| guide["stops_a_call"] == true)
            .count();
        assert_eq!(marked, stop, "{listed}");
    }
}

#[test]
fn a_try_shows_the_stop_and_then_what_the_call_would_bring() {
    let world = World::with_a_guide_on_migrations();
    let on_releases = "commands = [\"./release.sh\"]";
    world.put("guides/after.md", &guide(on_releases, "Tell them."));
    let args = ["guides", "try", "--command", RELEASE, "--json"];
    let tried: Value = serde_json::from_str(&world.says(EVERY, &args)).unwrap();
    assert_eq!(
        tried["stopped_with"],
        stopped_with(&world.before(OPENED, RELEASE))
    );
    assert_eq!(tried["stopped_by"][0]["guide"], "releases");
    assert_eq!(tried["text"], "Tell them.");
    let args = ["guides", "try", "--edit", MIGRATION];
    let said = world.says(STOPS_EDITS, &args);
    assert!(said.contains("would first be stopped"), "{said}");
    let said = world.says(EVERY, &args);
    assert_eq!(said.trim_end(), BODY);
}
