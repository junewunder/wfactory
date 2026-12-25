#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const STEP: [(&str, &str); 3] = [("WF_UNIT", "1"), ("WF_ATTEMPT", "2"), ("WF_EFFECT", "7")];
const EVERY: &str = "1";
const ONE_FOR_UNITS: &str = "one-for-units";

struct World {
    dir: tempfile::TempDir,
}

fn guide(paths: &str, body: &str) -> String {
    format!("+++\ncue = \"When it applies.\"\npaths = [\"{paths}\"]\n+++\n{body}\n")
}

fn context(printed: &str) -> String {
    let answer: Value = serde_json::from_str(printed).unwrap_or_else(|_| panic!("{printed:?}"));
    let told = &answer["hookSpecificOutput"];
    assert_eq!(told["hookEventName"], "PostToolUse");
    told["additionalContext"].as_str().unwrap().to_owned()
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        world.git(&world.repo(), &["init", "-q", "-b", "main"]);
        for (file, text) in [
            ("guides/top.md", guide("shared/**", "Share.")),
            ("apps/a/guides/of-a.md", guide("src/**", "Mind a.")),
            ("apps/a/src/x.rs", String::new()),
            ("apps/b/src/x.rs", String::new()),
            ("shared/x.rs", String::new()),
        ] {
            world.put(file, &text);
        }
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("repo")
    }

    fn log(&self) -> PathBuf {
        self.at("state/log.db")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn git(&self, folder: &Path, args: &[&str]) {
        let ran = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(folder)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.at(""))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_GUIDES", EVERY)
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in ["HOOK_HANDLERS", "HOOK_GUARDS", "HOOK_START_LINES"] {
            command.env_remove(name);
        }
        for (name, _) in STEP {
            command.env_remove(name);
        }
        command
    }

    fn starts(&self, mut command: Command, session: &str, event: &str, file: &Path) -> Child {
        let input = json!({
            "session_id": session, "cwd": self.repo(), "hook_event_name": event,
            "tool_name": "Edit", "tool_input": {"file_path": file}, "error": "refused",
        });
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        child
    }

    fn hears(&self, command: Command, session: &str, event: &str, file: &Path) -> String {
        printed(self.starts(command, session, event, file))
    }

    fn hook(&self) -> Command {
        self.command(&["hook", "claude-code"])
    }

    fn hook_in_a_lane(&self, guides: &str) -> Command {
        let mut hook = self.hook();
        hook.envs(STEP).env("HOOK_GUIDES", guides);
        hook
    }

    fn edits(&self, session: &str, file: &str) -> String {
        let file = self.repo().join(file);
        self.hears(self.hook(), session, "PostToolUse", &file)
    }

    fn edits_in_a_lane(&self, guides: &str, session: &str, file: &str) -> String {
        let file = self.repo().join(file);
        self.hears(self.hook_in_a_lane(guides), session, "PostToolUse", &file)
    }

    fn hears_as(&self, subagent: Option<&str>, mut input: Value) -> String {
        input["session_id"] = json!("s");
        input["cwd"] = json!(self.repo());
        if let Some(subagent) = subagent {
            input["agent_id"] = json!(subagent);
        }
        let mut child = self.hook().spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        printed(child)
    }

    fn edits_as(&self, subagent: Option<&str>, file: &str) -> String {
        let input = json!({
            "hook_event_name": "PostToolUse", "tool_name": "Edit",
            "tool_input": {"file_path": self.repo().join(file)},
        });
        self.hears_as(subagent, input)
    }

    fn session_starts(&self, subagent: Option<&str>, source: &str) -> String {
        let input = json!({"hook_event_name": "SessionStart", "source": source});
        self.hears_as(subagent, input)
    }

    fn asks(&self, verb: &str) -> Output {
        self.command(&["guides", verb, "--json"]).output().unwrap()
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        logdb::Reader::open(&self.log(), None)
            .unwrap()
            .events(&logdb::Filter {
                name: Some(name.to_owned()),
                limit: 100,
                ..logdb::Filter::default()
            })
            .unwrap()
            .into_iter()
            .map(|event| event.fields)
            .collect()
    }
}

fn printed(child: Child) -> String {
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_lanes_session_and_one_with_no_unit_get_the_same_text_once_each() {
    let world = World::new();
    let opened = world.edits("opened", "apps/a/src/x.rs");
    let in_a_lane = world.edits_in_a_lane(EVERY, "lane", "apps/a/src/x.rs");
    assert_eq!(context(&opened), "Mind a.");
    assert_eq!(in_a_lane, opened);
    assert_eq!(world.edits("opened", "apps/a/src/y.rs"), "");
    assert_eq!(world.edits_in_a_lane(EVERY, "lane", "apps/a/src/y.rs"), "");
    assert_eq!(
        world.logged("guide.delivered"),
        [
            json!({"session": "opened", "guide": "of-a", "path": "apps/a/src/x.rs"}),
            json!({
                "unit": 1, "attempt": 2, "effect": 7,
                "session": "lane", "guide": "of-a", "path": "apps/a/src/x.rs",
            }),
        ]
    );
}

const PARENT: Option<&str> = None;
const SUBAGENT: Option<&str> = Some("a1");
const OTHER_SUBAGENT: Option<&str> = Some("a2");

#[test]
fn a_compacted_conversation_gets_the_guide_again_at_its_next_matching_edit_and_once() {
    let world = World::new();
    let first = world.edits_as(PARENT, "apps/a/src/x.rs");
    assert_eq!(context(&first), "Mind a.");
    for _ in 0..2 {
        assert_eq!(world.session_starts(PARENT, "compact"), "");
        assert_eq!(world.edits_as(PARENT, "apps/b/src/x.rs"), "");
        assert_eq!(world.edits_as(PARENT, "apps/a/src/x.rs"), first);
        assert_eq!(world.edits_as(PARENT, "apps/a/src/x.rs"), "");
    }
    let compactions: Vec<Value> = world
        .logged("guide.delivered")
        .iter()
        .map(|delivered| delivered["compactions"].clone())
        .collect();
    assert_eq!(compactions, [Value::Null, json!(1), json!(2)]);
}

#[test]
fn a_session_resumed_without_a_compaction_does_not_get_the_guide_again() {
    let world = World::new();
    assert_ne!(world.edits_as(PARENT, "shared/x.rs"), "");
    assert_eq!(world.session_starts(PARENT, "resume"), "");
    assert_eq!(world.edits_as(PARENT, "shared/x.rs"), "");
    world.session_starts(PARENT, "compact");
    assert_ne!(world.edits_as(PARENT, "shared/x.rs"), "");
    assert_eq!(world.session_starts(PARENT, "resume"), "");
    assert_eq!(world.edits_as(PARENT, "shared/x.rs"), "");
}

#[test]
fn a_subagent_and_its_parent_each_get_the_guide_once_whoever_edits_first() {
    for order in [
        [PARENT, SUBAGENT, OTHER_SUBAGENT],
        [SUBAGENT, OTHER_SUBAGENT, PARENT],
    ] {
        let world = World::new();
        for agent in order {
            let told = world.edits_as(agent, "shared/x.rs");
            assert_eq!(context(&told), "Share.", "{agent:?}");
        }
        for agent in order {
            assert_eq!(world.edits_as(agent, "shared/x.rs"), "", "{agent:?}");
        }
        let told: Vec<Value> = world
            .logged("guide.delivered")
            .iter()
            .map(|delivered| delivered["subagent"].clone())
            .collect();
        assert_eq!(told, order.map(|agent| json!(agent)));
    }
}

#[test]
fn a_compaction_brings_the_guide_back_to_the_context_it_happened_in_and_to_no_other() {
    for (compacted, other) in [(PARENT, SUBAGENT), (SUBAGENT, PARENT)] {
        let world = World::new();
        for agent in [compacted, other] {
            assert_ne!(world.edits_as(agent, "shared/x.rs"), "");
        }
        assert_eq!(world.session_starts(compacted, "compact"), "");
        assert_eq!(world.edits_as(other, "shared/x.rs"), "", "{other:?}");
        let again = world.edits_as(compacted, "shared/x.rs");
        assert_eq!(context(&again), "Share.", "{compacted:?}");
    }
}

#[test]
fn a_codex_patch_brings_the_guides_of_every_file_it_touches() {
    let world = World::new();
    world.put("apps/b/guides/of-b.md", &guide("lib/**", "Mind b."));
    let patch = "*** Begin Patch\n*** Add File: notes.md\n+a\n*** Update File: apps/a/src/x.rs\n*** Move to: apps/b/lib/x.rs\n@@\n-a\n+b\n*** End Patch";
    let input = json!({
        "session_id": "s", "cwd": world.repo(), "hook_event_name": "PostToolUse",
        "tool_name": "apply_patch", "tool_input": {"command": patch}, "tool_response": "",
    });
    let mut child = world.command(&["hook", "codex"]).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.to_string().as_bytes()).unwrap();
    drop(stdin);
    assert_eq!(context(&printed(child)), "Mind a.\n\nMind b.");
}

#[test]
fn a_guide_is_given_only_for_a_file_changed_under_the_folder_that_holds_it() {
    let world = World::new();
    world.put("apps/b/guides/of-b.md", &guide("lib/**", "Mind b."));
    assert_eq!(world.edits("s", "apps/b/src/x.rs"), "");
    assert_eq!(world.edits("s", "src/x.rs"), "");
    let file = world.repo().join("apps/a/src/x.rs");
    for event in ["PreToolUse", "PostToolUseFailure"] {
        assert_eq!(world.hears(world.hook(), "s", event, &file), "", "{event}");
    }
    let other = world.at("other");
    std::fs::create_dir_all(other.join("guides")).unwrap();
    std::fs::write(other.join("guides/other.md"), guide("**", "Not ours.")).unwrap();
    world.git(&other, &["init", "-q"]);
    let there = other.join("x.rs");
    assert_eq!(world.hears(world.hook(), "s", "PostToolUse", &there), "");
    assert_eq!(context(&world.edits("s", "apps/a/src/x.rs")), "Mind a.");
}

#[test]
fn an_edit_in_another_work_tree_of_the_repository_gets_the_guide_as_it_is_there() {
    let world = World::new();
    world.git(&world.repo(), &["add", "."]);
    world.git(&world.repo(), &["commit", "-qm", "first"]);
    world.git(&world.repo(), &["worktree", "add", "-q", "../tree"]);
    let tree = world.at("tree");
    std::fs::write(
        tree.join("guides/top.md"),
        guide("shared/**", "Share more."),
    )
    .unwrap();
    let there = tree.join("shared/x.rs");
    let told = world.hears(world.hook(), "s", "PostToolUse", &there);
    assert_eq!(context(&told), "Share more.");
}

#[test]
fn an_edit_under_no_guides_paths_opens_neither_store_nor_log() {
    let world = World::new();
    assert_eq!(world.edits_in_a_lane(EVERY, "lane", "apps/b/src/x.rs"), "");
    assert!(!world.at("state").exists());
    world.edits("opened", "apps/b/src/x.rs");
    let recorded = world.logged("cmd.end").len();
    std::fs::rename(world.log(), world.at("log-so-far")).unwrap();
    std::fs::rename(world.at("state/state.db"), world.at("store-so-far")).unwrap();
    assert_eq!(world.edits("opened", "apps/b/src/x.rs"), "");
    assert!(!world.log().exists() && !world.at("state/state.db").exists());
    assert!(recorded > 0, "the session itself is recorded once");
}

#[test]
fn a_factory_may_say_which_guides_a_units_session_gets() {
    let world = World::new();
    let edits = |file: &str| world.edits_in_a_lane(ONE_FOR_UNITS, "lane", file);
    assert_eq!(edits("apps/a/src/x.rs"), "");
    assert_eq!(context(&edits("shared/x.rs")), "Share.");
    assert_eq!(world.logged("guide.delivered").len(), 1);
}

#[test]
fn edits_at_the_same_moment_give_a_conversation_the_guide_once() {
    let world = World::new();
    let file = world.repo().join("shared/x.rs");
    let hooks: Vec<Child> = (0..4)
        .map(|_| world.starts(world.hook(), "s", "PostToolUse", &file))
        .collect();
    let told: Vec<String> = hooks
        .into_iter()
        .map(printed)
        .filter(|said| !said.is_empty())
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(world.logged("guide.delivered").len(), 1);
}

#[test]
fn a_malformed_guide_fails_the_check_and_the_hook_gives_the_others() {
    let world = World::new();
    let checked = world.asks("check");
    assert!(checked.status.success(), "{checked:?}");
    world.put("guides/broken.md", "Share, but when?");
    world.put("apps/b/guides/top.md", &guide("src/**", "Another top."));
    let refused = world.asks("check");
    assert!(!refused.status.success(), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    for part in [
        "guides/broken.md: it has no front matter",
        "has the same name",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert_eq!(context(&world.edits("s", "shared/x.rs")), "Share.");
    let listed: Value = serde_json::from_slice(&world.asks("list").stdout).unwrap();
    let files: Vec<&Value> = listed["guides"]
        .as_array()
        .unwrap()
        .iter()
        .map(|guide| &guide["file"])
        .collect();
    assert_eq!(
        files,
        [
            "apps/a/guides/of-a.md",
            "apps/b/guides/top.md",
            "guides/top.md"
        ]
    );
}

#[test]
fn a_factory_without_the_call_has_no_guides() {
    let world = World::new();
    let mut hook = world.hook();
    hook.env_remove("HOOK_GUIDES");
    let file = world.repo().join("shared/x.rs");
    assert_eq!(world.hears(hook, "s", "PostToolUse", &file), "");
    let mut command = world.command(&["guides", "list"]);
    command.env_remove("HOOK_GUIDES");
    assert!(!command.output().unwrap().status.success());
}
