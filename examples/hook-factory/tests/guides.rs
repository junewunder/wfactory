#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const STEP: [(&str, &str); 3] = [("WF_UNIT", "1"), ("WF_ATTEMPT", "2"), ("WF_EFFECT", "7")];
const EVERY: &str = "1";
const ONE_FOR_UNITS: &str = "one-for-units";
const NAMES_NO_PATH: &str = "python3 fix.py";
const GIT_THAT_COUNTS: &str =
    "#!/bin/sh\necho \"$*\" >> \"$GIT_CALLS\"\nexec \"$REAL_GIT\" \"$@\"\n";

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
        for name in [
            "HOOK_HANDLERS",
            "HOOK_GUARDS",
            "HOOK_START_LINES",
            "HOOK_TOGETHER",
        ] {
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

    fn commits(&self) {
        self.git(&self.repo(), &["add", "."]);
        self.git(&self.repo(), &["commit", "-qm", "first"]);
    }

    fn hears_of_a_shell_call(
        &self,
        mut hook: Command,
        session: &str,
        event: &str,
        command: &str,
    ) -> String {
        let input = json!({
            "session_id": session, "cwd": self.repo(), "hook_event_name": event,
            "tool_name": "Bash", "tool_use_id": "t", "tool_input": {"command": command},
            "tool_response": {}, "error": "Exit code 1",
        });
        let mut child = hook.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        printed(child)
    }

    fn begins(&self, session: &str, command: &str) {
        let told = self.hears_of_a_shell_call(self.hook(), session, "PreToolUse", command);
        assert_eq!(told, "");
    }

    fn ends(&self, session: &str, command: &str) -> String {
        self.hears_of_a_shell_call(self.hook(), session, "PostToolUse", command)
    }

    fn runs(&self, session: &str, command: &str, does: impl Fn()) -> String {
        self.begins(session, command);
        does();
        self.ends(session, command)
    }

    fn removes(&self, file: &str) {
        std::fs::remove_file(self.repo().join(file)).unwrap();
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
fn a_lanes_edit_under_no_guides_paths_and_a_command_that_reads_open_neither_store_nor_log() {
    let world = World::new();
    assert_eq!(world.edits_in_a_lane(EVERY, "lane", "apps/b/src/x.rs"), "");
    let hook = world.hook_in_a_lane(EVERY);
    let told = world.hears_of_a_shell_call(hook, "lane", "PostToolUse", NAMES_NO_PATH);
    assert_eq!(told, "");
    assert!(!world.at("state").exists());
    world.edits("opened", "apps/b/src/x.rs");
    let recorded = world.logged("cmd.end").len();
    std::fs::rename(world.log(), world.at("log-so-far")).unwrap();
    std::fs::rename(world.at("state/state.db"), world.at("store-so-far")).unwrap();
    assert_eq!(world.runs("opened", "ls", || ()), "");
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

#[test]
fn a_script_that_names_no_path_brings_the_guides_of_what_it_changed_once() {
    let world = World::new();
    world.commits();
    let changes = || {
        for file in ["apps/a/src/x.rs", "apps/b/src/x.rs", "shared/x.rs"] {
            world.put(file, "changed");
        }
    };
    let told = world.runs("s", NAMES_NO_PATH, changes);
    assert_eq!(context(&told), "Mind a.\n\nShare.");
    let again = || world.put("apps/a/src/x.rs", "changed again");
    assert_eq!(world.runs("s", NAMES_NO_PATH, again), "");
    assert_eq!(world.edits("s", "shared/x.rs"), "");
    assert_eq!(
        world.logged("guide.delivered"),
        [
            json!({"session": "s", "guide": "of-a", "path": "apps/a/src/x.rs"}),
            json!({"session": "s", "guide": "top", "path": "shared/x.rs"}),
        ]
    );
}

#[test]
fn a_script_that_failed_brings_the_guide_of_what_it_changed_all_the_same() {
    let world = World::new();
    world.commits();
    world.begins("s", NAMES_NO_PATH);
    world.put("shared/x.rs", "changed");
    let hook = world.hook();
    let told = world.hears_of_a_shell_call(hook, "s", "PostToolUseFailure", NAMES_NO_PATH);
    let answer: Value = serde_json::from_str(&told).unwrap();
    let told = &answer["hookSpecificOutput"];
    assert_eq!(told["hookEventName"], "PostToolUseFailure");
    assert_eq!(told["additionalContext"], "Share.");
}

#[test]
fn a_file_modified_before_the_call_and_commands_that_only_read_bring_nothing() {
    let world = World::new();
    world.commits();
    world.put("shared/x.rs", "a draft");
    for command in [
        NAMES_NO_PATH,
        "git status --short shared",
        "grep -rn draft shared/x.rs apps/a/src",
    ] {
        assert_eq!(world.runs("s", command, || ()), "", "{command}");
    }
    let changes = || world.put("shared/x.rs", "changed");
    let told = world.runs("s", NAMES_NO_PATH, changes);
    assert_eq!(context(&told), "Share.");
}

#[test]
fn a_file_created_or_deleted_by_a_script_brings_the_guide_and_an_ignored_one_does_not() {
    let world = World::new();
    world.put(".gitignore", "*.log\n");
    world.commits();
    let ignored = || world.put("shared/x.log", "ignored");
    assert_eq!(world.runs("s", NAMES_NO_PATH, ignored), "");
    let creates = || world.put("shared/deep/new.rs", "new");
    let created = world.runs("s", NAMES_NO_PATH, creates);
    assert_eq!(context(&created), "Share.");
    let deletes = || world.removes("apps/a/src/x.rs");
    let deleted = world.runs("s", NAMES_NO_PATH, deletes);
    assert_eq!(context(&deleted), "Mind a.");
}

#[test]
fn a_file_two_sessions_could_have_changed_brings_the_guide_to_the_one_whose_call_ended() {
    let world = World::new();
    world.commits();
    world.begins("still-running", NAMES_NO_PATH);
    let changes = || world.put("shared/x.rs", "changed");
    let told = world.runs("ended", NAMES_NO_PATH, changes);
    assert_eq!(context(&told), "Share.");
    let given = [json!({"session": "ended", "guide": "top", "path": "shared/x.rs"})];
    assert_eq!(world.logged("guide.delivered"), given);
}

fn git_calls_of_a_shell_call(sets: &[(&str, &str)], brings: &str) -> usize {
    let world = World::new();
    world.commits();
    let path = std::env::var("PATH").unwrap();
    let real_git = std::env::split_paths(&path)
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    std::fs::create_dir(world.at("bin")).unwrap();
    os::write_program(world.at("bin/git"), GIT_THAT_COUNTS).unwrap();
    let hears = |event: &str| {
        let mut hook = world.hook();
        hook.env_remove("HOOK_GUIDES")
            .env("PATH", format!("{}:{path}", world.at("bin").display()))
            .env("REAL_GIT", &real_git)
            .env("GIT_CALLS", world.at("git-calls"))
            .envs(sets.iter().copied());
        world.hears_of_a_shell_call(hook, "s", event, NAMES_NO_PATH)
    };
    assert_eq!(hears("PreToolUse"), "");
    world.put("shared/x.rs", "changed");
    let told = hears("PostToolUse");
    let told = (!told.is_empty()).then(|| context(&told));
    assert_eq!(told.unwrap_or_default(), brings);
    let calls = std::fs::read_to_string(world.at("git-calls")).unwrap();
    calls.lines().count()
}

#[test]
fn guides_beside_the_notes_start_no_more_git_than_the_notes_alone() {
    let notes = ("HOOK_TOGETHER", "1");
    let guides = ("HOOK_GUIDES", EVERY);
    let alone = git_calls_of_a_shell_call(&[notes], "");
    assert!(alone > 0);
    assert_eq!(git_calls_of_a_shell_call(&[notes, guides], "Share."), alone);
    assert_eq!(git_calls_of_a_shell_call(&[guides], "Share."), alone);
}

const WEB: &str = "apps/web/a.ts";
const MOBILE: &str = "apps/mobile/a.ts";
const REMINDER: &str = "The two apps look alike.";

fn a_world_with_a_counterpart() -> World {
    let world = World::new();
    world.put(
        "guides/counterpart.md",
        &format!(
            "+++\ncue = \"One app changed.\"\nfinished = {{ changed = [\"apps/web/**\"], untouched = [\"apps/mobile/**\"] }}\n+++\n{REMINDER}\n"
        ),
    );
    world.put(WEB, "web");
    world.put(MOBILE, "mobile");
    world.commits();
    world
}

impl World {
    fn tells(&self, mut hook: Command, session: &str, mut input: Value) -> String {
        input["session_id"] = json!(session);
        input["cwd"] = json!(self.repo());
        let mut child = hook.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        printed(child)
    }

    fn begins_its_session(&self, hook: Command, session: &str) {
        let start = json!({"hook_event_name": "SessionStart", "source": "startup"});
        assert_eq!(self.tells(hook, session, start), "");
    }

    fn stops(&self, hook: Command, session: &str, held_before: bool) -> String {
        let stop = json!({"hook_event_name": "Stop", "stop_hook_active": held_before});
        self.tells(hook, session, stop)
    }

    fn submits(&self, hook: Command, session: &str, outcome: &str) -> String {
        let submit = json!({
            "hook_event_name": "PreToolUse", "tool_name": "mcp__wf__submit",
            "tool_use_id": "submit", "tool_input": {"outcome": outcome, "report": "r"},
        });
        self.tells(hook, session, submit)
    }

    fn runs_in_a_lane(&self, session: &str, does: impl Fn()) {
        for event in ["PreToolUse", "PostToolUse"] {
            let hook = self.hook_in_a_lane(EVERY);
            let told = self.hears_of_a_shell_call(hook, session, event, NAMES_NO_PATH);
            assert_eq!(told, "", "{event}");
            if event == "PreToolUse" {
                does();
            }
        }
    }
}

fn held_with(printed: &str) -> String {
    let answer: Value = serde_json::from_str(printed).unwrap_or_else(|_| panic!("{printed:?}"));
    assert_eq!(answer["decision"], "block");
    answer["reason"].as_str().unwrap().to_owned()
}

#[test]
fn a_session_that_left_the_counterpart_alone_is_held_at_its_stop_once() {
    let world = a_world_with_a_counterpart();
    world.begins_its_session(world.hook(), "s");
    assert_eq!(
        world.runs("s", NAMES_NO_PATH, || world.put(WEB, "changed")),
        ""
    );
    assert_eq!(
        world.stops(world.hook(), "s", true),
        "",
        "held by another before"
    );
    let told = world.stops(world.hook(), "s", false);
    assert_eq!(held_with(&told), REMINDER);
    assert_eq!(world.stops(world.hook(), "s", true), "");
    world.runs("s", NAMES_NO_PATH, || world.put(WEB, "changed again"));
    assert_eq!(world.stops(world.hook(), "s", false), "");
    assert_eq!(
        world.logged("guide.delivered"),
        [json!({"session": "s", "guide": "counterpart", "path": WEB})]
    );
}

#[test]
fn a_session_that_changed_both_or_neither_ends_at_once() {
    for files in [&[WEB, MOBILE][..], &[MOBILE], &["shared/other.txt"]] {
        let world = a_world_with_a_counterpart();
        std::fs::remove_file(world.repo().join("guides/top.md")).unwrap();
        world.begins_its_session(world.hook(), "s");
        for file in files {
            let changes = || world.put(file, "changed");
            assert_eq!(world.runs("s", NAMES_NO_PATH, changes), "", "{file}");
        }
        assert_eq!(world.stops(world.hook(), "s", false), "", "{files:?}");
    }
}

#[test]
fn a_file_modified_before_the_session_or_by_another_does_not_hold_it() {
    let world = a_world_with_a_counterpart();
    world.put(WEB, "a draft");
    world.begins_its_session(world.hook(), "s");
    assert_eq!(world.stops(world.hook(), "s", false), "", "only answered");
    world.runs("s", NAMES_NO_PATH, || ());
    assert_eq!(world.stops(world.hook(), "s", false), "", "changed nothing");
    world.begins("s", NAMES_NO_PATH);
    world.runs("another", NAMES_NO_PATH, || world.put(WEB, "by another"));
    world.ends("s", NAMES_NO_PATH);
    assert_eq!(world.stops(world.hook(), "s", false), "", "perhaps another");
    assert_eq!(world.logged("guide.delivered"), [Value::Null; 0]);
}

#[test]
fn the_reminder_and_what_others_say_at_the_stop_make_one_message() {
    let world = a_world_with_a_counterpart();
    world.runs("s", NAMES_NO_PATH, || world.put(WEB, "changed"));
    let mut hook = world.hook();
    hook.env("HOOK_HANDLERS", "counts");
    let held = held_with(&world.stops(hook, "s", false));
    assert!(held.contains("counts 0 units"), "{held}");
    assert!(held.contains(REMINDER), "{held}");
}

#[test]
fn a_lanes_session_is_reminded_before_its_work_is_handed_in_and_not_sent_back() {
    let world = a_world_with_a_counterpart();
    let hook = || world.hook_in_a_lane(EVERY);
    world.put(WEB, "by an earlier session");
    world.begins_its_session(hook(), "l");
    assert_eq!(world.submits(hook(), "l", "done"), "", "changed nothing");
    world.runs_in_a_lane("l", || world.put(WEB, "changed"));
    assert_eq!(world.submits(hook(), "l", "cant"), "");
    let told = world.submits(hook(), "l", "done");
    let answer: Value = serde_json::from_str(&told).unwrap_or_else(|_| panic!("{told:?}"));
    let answer = &answer["hookSpecificOutput"];
    assert_eq!(answer["permissionDecision"], "deny");
    let why = answer["permissionDecisionReason"].as_str().unwrap();
    assert!(why.starts_with(REMINDER), "{why}");
    assert!(why.contains("submit again"), "{why}");
    assert_eq!(world.submits(hook(), "l", "done"), "");
    assert_eq!(world.stops(hook(), "l", false), "");
}

#[test]
fn a_lanes_session_that_changed_the_counterpart_too_or_never_submits_done_is_not_held() {
    let world = a_world_with_a_counterpart();
    let hook = || world.hook_in_a_lane(EVERY);
    world.begins_its_session(hook(), "l");
    world.runs_in_a_lane("l", || world.put(WEB, "changed"));
    assert_eq!(world.submits(hook(), "l", "needs"), "");
    assert_eq!(world.stops(hook(), "l", false), "");
    world.runs_in_a_lane("l", || world.put(MOBILE, "changed"));
    assert_eq!(world.submits(hook(), "l", "done"), "");
}
