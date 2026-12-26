#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::LazyLock;

use serde_json::{Value, json};
use test_services::command_in_world;

const STEP: [(&str, &str); 3] = [("WF_UNIT", "1"), ("WF_ATTEMPT", "2"), ("WF_EFFECT", "7")];
const EVERY: &str = "1";
const ONE_FOR_UNITS: &str = "one-for-units";
const NAMES_NO_PATH: &str = "python3 fix.py";
const GIT_THAT_COUNTS: &str =
    "#!/bin/sh\necho \"$*\" >> \"$GIT_CALLS\"\nexec \"$REAL_GIT\" \"$@\"\n";

static HOLDS_THE_DIGEST_OF_THE_FACTORY: LazyLock<PathBuf> = LazyLock::new(|| {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join("guides_cache");
    let aside = tempfile::tempdir().unwrap();
    let made = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), aside.path())
        .args(["job", "sweep"])
        .current_dir(aside.path())
        .env("HOME", aside.path())
        .env("WF_STATE_DIR", aside.path().join("state"))
        .env("XDG_CACHE_HOME", &cache)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    cache
});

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
            .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_THE_FACTORY)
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
            json!({"session": "opened", "guide": "of-a", "cue": "paths", "path": "apps/a/src/x.rs", "body_words": 2}),
            json!({
                "unit": 1, "attempt": 2, "effect": 7,
                "session": "lane", "guide": "of-a", "cue": "paths", "path": "apps/a/src/x.rs", "body_words": 2,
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

const PROVIDERS: &str = "# Providers\n\nWho sends.\n\n## Retries\n\nTry twice.\n\n```sh\n# not a heading\n```\n\n### Waiting\n\nWait.\n\n## Limits\n\nTen.\n";
const RETRIES: &str =
    "## Retries\n\nTry twice.\n\n```sh\n# not a heading\n```\n\n### Waiting\n\nWait.";

fn guide_from(paths: &str, from: &str) -> String {
    format!("+++\ncue = \"When it applies.\"\npaths = [\"{paths}\"]\nfrom = \"{from}\"\n+++\n")
}

impl World {
    fn is_refused_by_the_check(&self) -> String {
        let refused = self.asks("check");
        assert!(!refused.status.success(), "{refused:?}");
        String::from_utf8(refused.stderr).unwrap()
    }
}

#[test]
fn an_edit_gives_the_named_section_as_it_stands_and_a_renamed_heading_fails_the_check() {
    let world = World::new();
    world.put("docs/providers.md", PROVIDERS);
    world.put(
        "guides/top.md",
        &guide_from("shared/**", "docs/providers.md#retries"),
    );
    let checked = world.asks("check");
    assert!(checked.status.success(), "{checked:?}");
    assert_eq!(context(&world.edits("first", "shared/x.rs")), RETRIES);
    let changed = PROVIDERS.replace("twice", "three times");
    world.put("docs/providers.md", &changed);
    assert_eq!(world.edits("first", "shared/x.rs"), "");
    assert_eq!(
        context(&world.edits("second", "shared/x.rs")),
        RETRIES.replace("twice", "three times")
    );
    world.put(
        "docs/providers.md",
        &PROVIDERS.replace("Retries", "Trying again"),
    );
    let said = world.is_refused_by_the_check();
    let says = "guides/top.md: docs/providers.md has no heading #retries: its headings are #providers, #trying-again, #waiting, #limits";
    assert!(said.contains(says), "{said}");
    assert_eq!(world.edits("third", "shared/x.rs"), "");
    world.put(".gitignore", "docs/\n");
    let said = world.is_refused_by_the_check();
    assert!(
        said.contains("git sees no file docs/providers.md"),
        "{said}"
    );
}

#[test]
fn a_document_of_2000_words_gives_its_path_and_headings_in_200_words() {
    let world = World::new();
    let filler = "filler ".repeat(1000);
    world.put(
        "docs/long.md",
        &format!("# Long\n\nWhat it is about.\n\n## One\n\n{filler}\n\n## Two\n\n{filler}\n"),
    );
    world.put("guides/top.md", &guide_from("shared/**", "docs/long.md"));
    let told = context(&world.edits("s", "shared/x.rs"));
    assert!(told.split_whitespace().count() <= 200, "{told}");
    for part in [
        "Read docs/long.md before you go on",
        "What it is about.",
        "# Long\n## One\n## Two",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert!(!told.contains("filler"), "{told}");
}

#[test]
fn one_guide_gives_each_of_its_areas_its_own_document_once() {
    let world = World::new();
    world.put("docs/providers.md", PROVIDERS);
    world.put("docs/b.md", "Mind b.\n");
    world.put(
        "guides/top.md",
        "+++\ncue = \"An area has a document.\"\n\n[[areas]]\npaths = [\"shared/**\"]\nfrom = \"docs/providers.md#limits\"\n\n[[areas]]\npaths = [\"apps/b/**\"]\nfrom = \"docs/b.md\"\n+++\n",
    );
    for _ in 0..2 {
        assert_eq!(
            context(&world.edits("s", "shared/x.rs")),
            "## Limits\n\nTen."
        );
        assert_eq!(world.edits("s", "shared/x.rs"), "");
        assert_eq!(context(&world.edits("s", "apps/b/src/x.rs")), "Mind b.");
        assert_eq!(world.edits("s", "apps/b/src/x.rs"), "");
        assert_eq!(world.session_starts(PARENT, "compact"), "");
    }
    let given = &world.logged("guide.delivered")[0];
    let limits = json!({
        "session": "s", "guide": "top", "from": "docs/providers.md#limits", "cue": "paths", "path": "shared/x.rs", "body_words": 3,
    });
    assert_eq!(given, &limits);
    let checked: Value = serde_json::from_slice(&world.asks("check").stdout).unwrap();
    assert_eq!(checked["guides"], 2, "a guide with areas is one guide");
    world.put("docs/b.md", "");
    let said = world.is_refused_by_the_check();
    assert!(said.contains("guides/top.md: docs/b.md is empty"), "{said}");
    assert_eq!(
        context(&world.edits("later", "shared/x.rs")),
        "## Limits\n\nTen."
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
            json!({"session": "s", "guide": "of-a", "cue": "paths", "path": "apps/a/src/x.rs", "body_words": 2}),
            json!({"session": "s", "guide": "top", "cue": "paths", "path": "shared/x.rs", "body_words": 1}),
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
    let given = [
        json!({"session": "ended", "guide": "top", "cue": "paths", "path": "shared/x.rs", "body_words": 1}),
    ];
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
        [
            json!({"session": "s", "guide": "counterpart", "cue": "finished", "path": WEB, "body_words": 5})
        ]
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

impl World {
    fn asks_a_server(&self, takes_corrections: bool, method: &str, params: &Value) -> Value {
        let offers = takes_corrections.then_some("HOOK_CORRECTIONS");
        self.asks_a_server_that_offers(offers, method, params)
    }

    fn asks_a_server_that_offers(
        &self,
        offers: Option<&str>,
        method: &str,
        params: &Value,
    ) -> Value {
        let mut command = self.command(&["mcp"]);
        command
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("T3CODE_THREAD_ID")
            .envs(offers.map(|name| (name, "1")));
        let mut server = command.spawn().unwrap();
        let asked = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut stdin = server.stdin.take().unwrap();
        writeln!(stdin, "{asked}").unwrap();
        let mut said = String::new();
        BufReader::new(server.stdout.take().unwrap())
            .read_line(&mut said)
            .unwrap();
        drop(stdin);
        let output = server.wait_with_output().unwrap();
        let reply: Value =
            serde_json::from_str(&said).unwrap_or_else(|_| panic!("{said:?} {output:?}"));
        reply["result"].clone()
    }

    fn corrects(&self, arguments: &Value) -> (bool, String) {
        let call = json!({"name": "keep_correction", "arguments": arguments});
        let answered = self.asks_a_server(true, "tools/call", &call);
        (
            answered["isError"] == true,
            answered["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn refuses(&self, arguments: &Value, says: &str) {
        let before = self.guide_files();
        let (refused, text) = self.corrects(arguments);
        assert!(refused && text.contains(says), "{says}: {text}");
        assert_eq!(self.guide_files(), before, "{arguments}");
    }

    fn guide_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.repo().join("guides"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort_unstable();
        names
    }
}

#[test]
fn a_correction_no_check_can_hold_becomes_a_guide_that_a_later_session_gets() {
    let world = World::new();
    let notes = ["AGENTS.md", "CLAUDE.md", ".claude/memory/MEMORY.md"];
    for file in notes {
        world.put(file, "Ours.");
    }
    let (refused, told) = world.corrects(&json!({
        "correction": "Don't greet a reader twice.\n\n+++\nPart once.",
        "paths": ["apps/b/**"],
        "why_no_check": "Whether a text greets\nis a matter of \"taste\".",
    }));
    assert!(!refused, "{told}");
    let file = "dont-greet-a-reader-twice-part.md";
    let path = world.repo().join("guides").join(file);
    assert!(told.contains(&path.display().to_string()), "{told}");
    assert_eq!(world.guide_files(), [file, "top.md"]);
    for file in notes {
        let kept = std::fs::read_to_string(world.repo().join(file)).unwrap();
        assert_eq!(kept, "Ours.");
    }
    let checked = world.asks("check");
    assert!(checked.status.success(), "{checked:?}");
    let listed: Value = serde_json::from_slice(&world.asks("list").stdout).unwrap();
    let guides = listed["guides"].as_array().unwrap();
    let kept = guides
        .iter()
        .find(|guide| guide["file"] == format!("guides/{file}"))
        .unwrap();
    assert_eq!(kept["guide"]["cue"], "This work may change apps/b/**.");
    let reason = "Whether a text greets is a matter of \"taste\".";
    assert_eq!(kept["guide"]["reason"], reason);
    assert_eq!(
        context(&world.edits("later", "apps/b/src/x.rs")),
        "Don't greet a reader twice.\n\n+++\nPart once."
    );
}

#[test]
fn a_correction_a_check_can_hold_writes_no_guide_and_asks_for_the_check() {
    let world = World::new();
    let (refused, told) = world.corrects(&json!({
        "correction": "Never shred.", "commands": ["shred"], "check": "a guard on shred",
    }));
    assert!(!refused, "{told}");
    let asks = "Add this check in this change: a guard on shred";
    assert!(told.contains(asks), "{told}");
    assert_eq!(world.guide_files(), ["top.md"]);
}

#[test]
fn a_correction_with_no_answer_or_nothing_to_call_for_it_is_refused_with_what_to_give() {
    let world = World::new();
    world.put(".gitignore", "guides/hidden.md\n");
    for (changed, says) in [
        (json!({"why_no_check": " "}), "why_no_check, the reason"),
        (json!({"check": "a lint"}), "give the one that is true"),
        (json!({"paths": [" "]}), "give paths, commands or words"),
        (
            json!({"paths": [], "why_no_check": null, "check": "a lint"}),
            "give paths, commands or words",
        ),
        (json!({"commands": ["cd a && shred"]}), "in commands, "),
        (json!({"paths": ["apps/b"]}), "FOLDER/**"),
        (json!({"paths": ["/apps/b/**"]}), "is no glob below"),
        (json!({"correction": " "}), "correction is empty"),
        (json!({"correction": "a ".repeat(201)}), "has 201 words"),
        (json!({"correction": "\u{6328}\u{62f6}"}), "give name"),
        (json!({"name": "../agents"}), "is no name for a guide"),
        (json!({"name": "top"}), "guides/top.md has that name"),
        (json!({"name": "hidden"}), "git ignores guides/hidden.md"),
    ] {
        let mut asked = json!({
            "correction": "Greet once.", "paths": ["apps/b/**"], "why_no_check": "It is taste.",
        });
        for (key, value) in changed.as_object().unwrap() {
            asked[key] = value.clone();
        }
        world.refuses(&asked, says);
    }
}

#[test]
fn a_guide_that_applies_in_the_same_place_is_named_and_not_doubled() {
    let world = World::new();
    world.put(
        "guides/card.md",
        "+++\ncue = \"This may greet.\"\nwords = [\"greeting card\"]\n+++\nGreet.\n",
    );
    let greets_once = |mut asked: Value| {
        asked["correction"] = json!("Greet once.");
        asked["why_no_check"] = json!("It is taste.");
        asked
    };
    world.refuses(
        &greets_once(json!({"paths": ["apps/a/src/x.rs"]})),
        "apps/a/guides/of-a.md: When it applies.",
    );
    world.refuses(
        &greets_once(json!({"words": ["a greeting card"]})),
        "guides/card.md: This may greet.",
    );
    let (refused, told) = world.corrects(&greets_once(json!({
        "paths": ["apps/a/src/x.rs"], "beside": ["of-a"],
    })));
    assert!(!refused, "{told}");
    assert_eq!(
        context(&world.edits("later", "apps/a/src/x.rs")),
        "Greet once.\n\nMind a."
    );
}

#[test]
fn a_correction_about_a_command_becomes_a_guide_given_when_it_runs_and_is_not_doubled() {
    let world = World::new();
    let asked = json!({
        "correction": "Shred once.", "commands": ["shred -u"], "why_no_check": "It is taste.",
    });
    let (refused, told) = world.corrects(&asked);
    assert!(!refused, "{told}");
    assert!(told.contains("after it first runs shred -u."), "{told}");
    assert_eq!(context(&world.ends("later", "shred -u a")), "Shred once.");
    let mut again = asked;
    again["correction"] = json!("Shred twice.");
    again["commands"] = json!(["shred"]);
    world.refuses(&again, "guides/shred-once.md: This work may run shred -u.");
}

#[test]
fn the_tool_for_corrections_is_served_only_where_the_factory_asks_for_it() {
    let world = World::new();
    let is_served = |takes_corrections| {
        let listed = world.asks_a_server(takes_corrections, "tools/list", &json!({}));
        let tools = listed["tools"].as_array().unwrap();
        tools.iter().any(|tool| tool["name"] == "keep_correction")
    };
    assert_eq!([true, false].map(is_served), [true, false]);
}

const RELEASES: &str = "+++\ncue = \"Cutting a release.\"\nwords = [\"release\", \"ship it\"]\npaths = [\"dist/**\"]\n+++\nTag first.\n";

impl World {
    fn with_a_guide_on_releases() -> World {
        let world = World::new();
        world.put("apps/a/guides/releases.md", RELEASES);
        world
    }

    fn starts_on_a_prompt(&self, mut hook: Command, session: &str, prompt: &str) -> Child {
        let input = json!({
            "session_id": session, "cwd": self.repo(), "hook_event_name": "UserPromptSubmit",
            "prompt": prompt,
        });
        let mut child = hook.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        child
    }

    fn types_with(&self, hook: Command, session: &str, prompt: &str) -> String {
        printed(self.starts_on_a_prompt(hook, session, prompt))
    }

    fn types(&self, session: &str, prompt: &str) -> String {
        self.types_with(self.hook(), session, prompt)
    }
}

fn beside_the_prompt(printed: &str) -> String {
    let answer: Value = serde_json::from_str(printed).unwrap_or_else(|_| panic!("{printed:?}"));
    let told = &answer["hookSpecificOutput"];
    assert_eq!(told["hookEventName"], "UserPromptSubmit");
    told["additionalContext"].as_str().unwrap().to_owned()
}

#[test]
fn a_prompt_with_a_guides_words_brings_its_body_once_and_the_log_keeps_only_those_words() {
    let world = World::with_a_guide_on_releases();
    let told = world.types("s", "Kindly SHIP it, marmalade.");
    assert_eq!(beside_the_prompt(&told), "Tag first.");
    assert_eq!(world.types("s", "Another release, marmalade."), "");
    assert_eq!(world.edits("s", "apps/a/dist/x"), "");
    assert_eq!(
        world.logged("guide.delivered"),
        [
            json!({"session": "s", "guide": "releases", "cue": "words", "words": "ship it", "body_words": 2})
        ]
    );
    let log = logdb::Reader::open(&world.log(), None).unwrap();
    let rows = log
        .query("SELECT name, fields FROM event UNION ALL SELECT name, fields FROM span")
        .unwrap()
        .rows;
    let rows = serde_json::to_string(&rows).unwrap().to_lowercase();
    assert!(rows.contains("ship it"), "{rows}");
    for word in ["kindly", "marmalade", "another"] {
        assert!(!rows.contains(word), "{word}: {rows}");
    }
}

#[test]
fn a_codex_prompt_brings_the_guide_too() {
    let world = World::with_a_guide_on_releases();
    let hook = world.command(&["hook", "codex"]);
    let told = world.types_with(hook, "s", "Cut a release");
    assert_eq!(beside_the_prompt(&told), "Tag first.");
}

#[test]
fn part_of_a_name_a_pasted_log_and_what_no_person_typed_bring_nothing() {
    let world = World::with_a_guide_on_releases();
    for prompt in [
        "It was released into target/release",
        "Why?\n\n```\nship it: release\n```",
        "<task-notification>release</task-notification>",
    ] {
        assert_eq!(world.types("s", prompt), "", "{prompt}");
    }
    let in_a_lane = world.types_with(world.hook_in_a_lane(EVERY), "lane", "Cut a release");
    assert_eq!(in_a_lane, "");
    assert!(world.logged("guide.delivered").is_empty());
    assert!(world.logged("hook.failed").is_empty());
}

const HANGING_AT_ONCE: usize = 8;

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "finds in /proc what a hook left running"
)]
fn a_look_for_guides_that_hangs_ends_at_the_hooks_limit_and_is_logged() {
    let path = std::env::var("PATH").unwrap();
    let at_once: Vec<(World, Child)> = (0..HANGING_AT_ONCE)
        .map(|_| {
            let world = World::with_a_guide_on_releases();
            std::fs::create_dir(world.at("bin")).unwrap();
            os::write_program(world.at("bin/git"), "#!/bin/sh\nexec sleep 60\n").unwrap();
            let mut hook = world.hook();
            hook.env("PATH", format!("{}:{path}", world.at("bin").display()))
                .env("HOOK_LIMIT_MS", "2000");
            let child = world.starts_on_a_prompt(hook, "s", "Nothing of note");
            (world, child)
        })
        .collect();
    for (world, child) in at_once {
        let ended = child.wait_with_output().unwrap();
        assert!(
            ended.status.success() && ended.stdout.is_empty(),
            "{ended:?}"
        );
        let late = world.logged("hook.over_time");
        assert_eq!(late.len(), 1, "{late:?}");
        assert_eq!(late[0]["handler"], "guides");
    }
}

const PASSAGE_ENDS: &str = "\n\n---\n\n";
const ANSWER_LIMIT_BYTES: usize = 32 * 1024;

impl World {
    fn is_asked(&self, question: &str) -> (bool, String) {
        let call = json!({"name": "ask_guides", "arguments": {"question": question}});
        let answered = self.asks_a_server_that_offers(Some("HOOK_QUESTIONS"), "tools/call", &call);
        (
            answered["isError"] == true,
            answered["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn answers(&self, question: &str) -> String {
        let (refused, text) = self.is_asked(question);
        assert!(!refused, "{text}");
        text
    }

    fn hears_the_answer(&self, subagent: Option<&str>, answer: &str) -> String {
        let mut hook = self.hook();
        hook.env("HOOK_QUESTIONS", "1");
        let mut input = json!({
            "session_id": "s", "cwd": self.repo(), "hook_event_name": "PostToolUse",
            "tool_name": "mcp__wf__ask_guides", "tool_input": {"question": "q"},
            "tool_response": [{"type": "text", "text": answer}],
        });
        if let Some(subagent) = subagent {
            input["agent_id"] = json!(subagent);
        }
        let mut child = hook.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        printed(child)
    }

    fn lists_as_not_found(&self) -> Value {
        let listed: Value = serde_json::from_slice(&self.asks("list").stdout).unwrap();
        listed["not_found"].clone()
    }
}

#[test]
fn of_forty_sections_the_one_that_shares_only_the_rarest_word_is_among_the_three() {
    let world = World::new();
    let sections: Vec<String> = (0..40)
        .map(|n| match n {
            27 => String::from("## Part 27\n\nTrim the lantern at dusk.\n"),
            _ => format!("## Part {n}\n\nA reader greets the clerk, then folds a card.\n"),
        })
        .collect();
    world.put("handbook/parts/all.md", &sections.join("\n"));
    let answer = world.answers("Which reader greets the clerk who folds a card by the lantern?");
    let passages: Vec<&str> = answer.split(PASSAGE_ENDS).collect();
    assert_eq!(passages.len(), 3, "{answer}");
    assert_eq!(
        passages[0],
        "handbook/parts/all.md, line 109: Part 27\n\nTrim the lantern at dusk."
    );
    world.put("handbook/b.md", "# Ferns\n\n```sh runs\nmist\n```\n");
    assert_eq!(
        world.answers("When do ferns want water?"),
        "handbook/b.md, line 1: Ferns\n\n```sh\nmist\n```"
    );
}

#[test]
fn a_question_nothing_answers_says_what_was_searched_and_is_listed_until_a_guide_answers_it() {
    let world = World::new();
    world.put("handbook/a.md", "# Cards\n\nFold them.\n");
    world.put("elsewhere/b.md", "# Lanterns\n\nTrim them.\n");
    let question = "How do I trim\na lantern?";
    let told = world.answers(question);
    assert_eq!(world.answers(question), told);
    let searched = "apps/a/guides/of-a.md, guides/top.md, handbook/a.md.";
    assert!(told.starts_with("Nothing was found"), "{told}");
    assert!(told.contains(searched), "{told}");
    assert_eq!(world.logged("guide.not_found").len(), 2);
    let missing = json!([{"question": "How do I trim a lantern?", "asked": 2}]);
    assert_eq!(world.lists_as_not_found(), missing);
    let shown = world.command(&["guides", "list"]).output().unwrap().stdout;
    let shown = String::from_utf8(shown).unwrap();
    assert!(
        shown.contains("How do I trim a lantern? (asked 2 times)"),
        "{shown}"
    );
    world.put("guides/lanterns.md", &guide("shared/**", "Trim at dusk."));
    assert_eq!(world.lists_as_not_found(), json!([]));
    let (refused, why) = world.is_asked("What is it about?");
    assert!(refused && why.contains("names a subject"), "{why}");
    assert_eq!(world.logged("guide.not_found").len(), 2);
}

#[test]
fn a_section_over_the_limit_gives_its_beginning_and_the_line_to_read_on_from() {
    let world = World::new();
    let mut lines: Vec<String> = (0..4000).map(|n| format!("Card number {n}.")).collect();
    lines[3000] = String::from("Trim the lantern.");
    let page = format!("# Cards\n\n{}\n", lines.join("\n"));
    world.put("handbook/a.md", &page);
    world.put("handbook/b.md", "# Lantern\n\nIt is lit.\n");
    let answer = world.answers("lantern");
    assert!(
        answer.len() <= ANSWER_LIMIT_BYTES && answer.len() > ANSWER_LIMIT_BYTES - 1000,
        "{} bytes",
        answer.len()
    );
    let [short, long] = answer.split(PASSAGE_ENDS).collect::<Vec<_>>()[..] else {
        panic!("{answer}");
    };
    assert_eq!(short, "handbook/b.md, line 1: Lantern\n\nIt is lit.");
    assert!(
        long.starts_with("handbook/a.md, line 1: Cards\n\nCard number 0.\n"),
        "{long}"
    );
    let (kept, ending) = long.rsplit_once("\n\n").unwrap();
    let next = kept.lines().count() + 1;
    assert_eq!(
        ending,
        format!(
            "Cut here: read on from line {next} of handbook/a.md. Of the rest, line 3003 matches the question best:\nTrim the lantern."
        )
    );
}

#[test]
fn a_guide_an_answer_holds_counts_as_given_to_the_one_that_asked() {
    let world = World::new();
    let answer = world.answers("How do I share?");
    assert_eq!(answer, "guides/top.md, a guide: When it applies.\n\nShare.");
    assert_eq!(world.hears_the_answer(SUBAGENT, &answer), "");
    assert_eq!(world.hears_the_answer(SUBAGENT, &answer), "");
    assert_eq!(
        world.logged("guide.delivered"),
        [
            json!({"session": "s", "subagent": "a1", "guide": "top", "cue": "question", "body_words": 1})
        ]
    );
    assert_eq!(world.edits_as(SUBAGENT, "shared/x.rs"), "");
    assert_eq!(context(&world.edits_as(PARENT, "shared/x.rs")), "Share.");
    world.hears_the_answer(PARENT, "Nothing was found: guides/of-a.md");
    assert_eq!(world.logged("guide.delivered").len(), 2);
}

#[test]
fn the_tool_for_questions_is_served_only_where_the_factory_asks_for_it() {
    let world = World::new();
    let is_served = |offers| {
        let listed = world.asks_a_server_that_offers(offers, "tools/list", &json!({}));
        let tools = listed["tools"].as_array().unwrap();
        tools.iter().any(|tool| tool["name"] == "ask_guides")
    };
    assert_eq!([Some("HOOK_QUESTIONS"), None].map(is_served), [true, false]);
}

const DEEP: &str = "crates/store/src/schema.rs";
const LIMITS_OF_ITS_OWN: &str = "limits-of-its-own";

fn of_words(name: &str, count: usize) -> String {
    let mut body = vec![name; count - 1].join(" ");
    body.push_str(" end.");
    body
}

fn named(file: &str) -> String {
    format!("Read {file} if this applies, since there is no room for it here: When it applies.")
}

impl World {
    fn put_of_words(&self, name: &str, paths: &str, count: usize) {
        let text = guide(paths, &of_words(name, count));
        self.put(&format!("guides/{name}.md"), &text);
    }

    fn guides_in(&self, event: &str) -> Vec<String> {
        let rows = self.logged(event);
        let names = rows.iter().map(|row| row["guide"].as_str().unwrap());
        names.map(str::to_owned).collect()
    }
}

fn a_world_where_three_apply() -> World {
    let world = World::new();
    world.put_of_words("around", "crates/**", 180);
    world.put_of_words("exact", DEEP, 180);
    world.put_of_words("near", "crates/store/**", 180);
    world
}

#[test]
fn of_three_guides_the_two_closest_come_whole_and_the_third_as_one_line_until_it_fits() {
    let world = a_world_where_three_apply();
    let told = context(&world.edits("s", DEEP));
    let whole = [of_words("exact", 180), of_words("near", 180)];
    assert_eq!(
        told,
        format!(
            "{}\n\n{}\n\n{}",
            whole[0],
            whole[1],
            named("guides/around.md")
        )
    );
    assert_eq!(world.guides_in("guide.delivered"), ["exact", "near"]);
    assert_eq!(
        world.logged("guide.held_back"),
        [json!({
            "session": "s", "guide": "around", "cue": "paths", "path": DEEP,
            "file": "guides/around.md", "body_words": 180, "at_the_finish": false,
        })]
    );
    assert_eq!(context(&world.edits("other", DEEP)), told, "two runs");
    let later = world.edits("s", "crates/store/src/lib.rs");
    assert_eq!(context(&later), of_words("around", 180));
    assert_eq!(world.edits("s", DEEP), "");
}

#[test]
fn a_shell_call_gives_the_closest_of_all_it_changed() {
    let world = a_world_where_three_apply();
    world.commits();
    let changes = || {
        for file in ["crates/a.rs", DEEP] {
            world.put(file, "changed");
        }
    };
    let told = context(&world.runs("s", NAMES_NO_PATH, changes));
    assert!(told.starts_with(&of_words("exact", 180)), "{told}");
    assert_eq!(world.guides_in("guide.delivered"), ["exact", "around"]);
    assert_eq!(world.guides_in("guide.held_back"), ["near"]);
}

#[test]
fn guides_equally_close_come_in_the_order_of_their_files() {
    let world = World::new();
    for name in ["c", "a", "b"] {
        world.put(
            &format!("guides/{name}.md"),
            &guide("crates/**", &format!("Mind {name}.")),
        );
    }
    for session in ["one", "two"] {
        assert_eq!(
            context(&world.edits(session, DEEP)),
            "Mind a.\n\nMind b.\n\nMind c."
        );
    }
    world.put("web/guides/from-web.md", &guide("src/**", "From web."));
    world.put("guides/web.md", &guide("web/src/**", "From the top."));
    assert_eq!(
        context(&world.edits("one", "web/src/x.rs")),
        "From the top.\n\nFrom web."
    );
}

#[test]
fn past_1500_words_a_guide_is_named_once_and_a_compaction_makes_room_again() {
    let world = World::new();
    for number in 0..8 {
        world.put_of_words(&format!("g{number}"), &format!("area{number}/**"), 200);
    }
    for number in 0..7 {
        let told = world.edits("s", &format!("area{number}/x.rs"));
        assert_eq!(context(&told), of_words(&format!("g{number}"), 200));
    }
    let last = "area7/x.rs";
    assert_eq!(context(&world.edits("s", last)), named("guides/g7.md"));
    assert_eq!(world.edits("s", last), "", "it was named");
    assert_eq!(world.logged("guide.held_back").len(), 1);
    assert_eq!(context(&world.edits("s", "shared/x.rs")), "Share.");
    assert_eq!(
        context(&world.edits_as(SUBAGENT, last)),
        of_words("g7", 200),
        "a subagent has a context of its own"
    );
    world.session_starts(PARENT, "compact");
    assert_eq!(context(&world.edits("s", last)), of_words("g7", 200));
}

#[test]
fn a_factory_may_set_limits_of_its_own_and_instructions_keep_to_them_too() {
    let world = World::new();
    world.put("CLAUDE.md", "Top.");
    world.put("shared/AGENTS.md", "Two.");
    world.put("guides/other.md", &guide("shared/x.rs", "One two."));
    let edits = |file: &str| world.edits_in_a_lane(LIMITS_OF_ITS_OWN, "lane", file);
    assert_eq!(
        context(&edits("shared/x.rs")),
        "One two.\n\nShare.\n\nRead shared/AGENTS.md if this applies, since there is no room for it here: Instructions kept beside the code they are about."
    );
    assert_eq!(
        context(&edits("shared/y.rs")),
        "From shared/AGENTS.md:\n\nTwo."
    );
    assert_eq!(context(&edits("apps/a/src/x.rs")), "Mind a.");
    world.put("guides/last.md", &guide("last/**", "Last."));
    assert_eq!(context(&edits("last/x.rs")), named("guides/last.md"));
}

fn a_world_where_four_apply_at_the_finish() -> World {
    let world = a_world_with_a_counterpart();
    for name in ["a", "b", "c"] {
        world.put(
            &format!("guides/{name}.md"),
            &format!(
                "+++\ncue = \"When it applies.\"\nfinished = {{ changed = [\"apps/web/**\"], untouched = [\"apps/mobile/**\"] }}\n+++\n{}\n",
                of_words(name, 190)
            ),
        );
    }
    world.commits();
    world
}

#[test]
fn a_guide_only_named_before_the_work_is_handed_in_does_not_hold_the_session_again() {
    let world = a_world_where_four_apply_at_the_finish();
    let hook = || world.hook_in_a_lane(EVERY);
    world.begins_its_session(hook(), "l");
    world.runs_in_a_lane("l", || world.put(WEB, "changed"));
    let told = world.submits(hook(), "l", "done");
    assert!(told.contains(&named("guides/c.md")), "{told}");
    assert!(told.contains(REMINDER), "{told}");
    assert_eq!(world.submits(hook(), "l", "done"), "");
}

#[test]
fn a_guide_only_named_at_a_stop_does_not_hold_the_next_one() {
    let world = a_world_where_four_apply_at_the_finish();
    world.begins_its_session(world.hook(), "s");
    world.runs("s", NAMES_NO_PATH, || world.put(WEB, "changed"));
    let held = held_with(&world.stops(world.hook(), "s", false));
    assert!(held.contains(&named("guides/c.md")), "{held}");
    assert_eq!(world.stops(world.hook(), "s", false), "");
}

#[test]
fn the_check_warns_of_guides_that_share_a_path_and_cannot_be_given_together() {
    let world = a_world_where_three_apply();
    let checked = || {
        let checked = world.asks("check");
        assert!(checked.status.success(), "{checked:?}");
        let checked: Value = serde_json::from_slice(&checked.stdout).unwrap();
        checked["warnings"].as_array().unwrap().clone()
    };
    assert_eq!(checked(), [Value::Null; 0], "no file is under all three");
    world.put(DEEP, "");
    let warnings = checked();
    let [warning] = &warnings[..] else {
        panic!("{warnings:?}");
    };
    let warning = warning.as_str().unwrap();
    for part in [
        DEEP,
        "guides/around.md, guides/exact.md, guides/near.md",
        "540 words",
    ] {
        assert!(warning.contains(part), "{part}: {warning}");
    }
    world.put_of_words("around", "crates/**", 40);
    assert_eq!(checked(), [Value::Null; 0]);
}

const TREES: &str = "+++\ncue = \"Adding a work tree.\"\ncommands = [\"git worktree add\", \"scripts/release.sh\"]\n+++\nName the tree.\n";
const VENDORED: &str =
    "+++\ncue = \"Reading vendored code.\"\nreads = [\"vendor/**\"]\n+++\nIt is not ours.\n";

impl World {
    fn with_guides_on_a_command_and_a_read() -> World {
        let world = World::new();
        for (file, text) in [
            ("guides/trees.md", TREES),
            ("guides/vendored.md", VENDORED),
            ("vendor/x/a.c", "int name;\n"),
            ("app/a.c", "int name;\n"),
            ("scripts/release.sh", "true\n"),
        ] {
            world.put(file, text);
        }
        world
    }

    fn hears_after(&self, session: &str, folder: &str, tool: &str, given: &Value) -> String {
        let input = json!({
            "session_id": session, "cwd": self.repo().join(folder),
            "hook_event_name": "PostToolUse", "tool_name": tool, "tool_use_id": "t",
            "tool_input": given, "tool_response": {},
        });
        let mut child = self.hook().spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        printed(child)
    }
}

#[test]
fn a_command_brings_the_guide_about_it_once_and_the_log_names_the_cue() {
    let world = World::with_guides_on_a_command_and_a_read();
    let command = "cd app && git worktree add ../b";
    let told = world.ends("s", command);
    assert_eq!(context(&told), "Name the tree.");
    assert_eq!(world.ends("s", command), "");
    assert_eq!(world.ends("s", "sh scripts/release.sh"), "");
    let hook = world.hook_in_a_lane(EVERY);
    let in_a_lane = world.hears_of_a_shell_call(hook, "lane", "PostToolUse", command);
    assert_eq!(in_a_lane, told);
    assert_eq!(
        world.logged("guide.delivered"),
        [
            json!({"session": "s", "guide": "trees", "cue": "commands", "command": "git worktree add", "body_words": 3}),
            json!({
                "unit": 1, "attempt": 2, "effect": 7,
                "session": "lane", "guide": "trees", "cue": "commands", "command": "git worktree add", "body_words": 3,
            }),
        ]
    );
}

#[test]
fn a_command_is_known_by_what_runs_and_where_and_not_by_its_text() {
    let world = World::with_guides_on_a_command_and_a_read();
    let other = world.at("other");
    std::fs::create_dir(&other).unwrap();
    world.git(&other, &["init", "-q"]);
    for (nth, command) in [
        "git -C app worktree add ../b",
        "timeout 5 git worktree add ../b",
        "sh -c 'git worktree add ../b'",
        "cd app && ../scripts/release.sh now",
        "bash scripts/release.sh",
    ]
    .into_iter()
    .enumerate()
    {
        let told = world.ends(&format!("runs-{nth}"), command);
        assert!(told.contains("Name the tree."), "{command}: {told:?}");
    }
    for command in [
        "echo \"git worktree add\"",
        "grep -rn 'git worktree add' app",
        "git worktree list",
        "git add worktree",
        "cd ../other && git worktree add ../b",
        "git -C ../other worktree add ../b",
        "cat scripts/release.sh",
        "app/release.sh",
    ] {
        assert_eq!(world.ends("s", command), "", "{command}");
    }
}

#[test]
fn a_command_calls_only_for_the_guides_kept_above_the_folder_it_ran_in() {
    let world = World::new();
    let deploys = "+++\ncue = \"Deploying.\"\ncommands = [\"make deploy\"]\n+++\nMind it.\n";
    world.put("apps/a/guides/deploys.md", deploys);
    assert_eq!(world.ends("s", "cd apps/b && make deploy"), "");
    let told = world.ends("s", "cd apps/a/src && make deploy");
    assert_eq!(context(&told), "Mind it.");
}

#[test]
fn a_file_read_with_the_tool_or_in_the_shell_and_a_folder_entered_bring_the_guide() {
    let world = World::with_guides_on_a_command_and_a_read();
    let file = world.repo().join("vendor/x/a.c");
    let told = world.hears_after("tool", "", "Read", &json!({"file_path": file}));
    assert_eq!(context(&told), "It is not ours.");
    let shell = |session: &str, folder: &str, command: &str| {
        world.hears_after(session, folder, "Bash", &json!({"command": command}))
    };
    for (session, folder, command) in [
        ("cat", "", "cat vendor/x/a.c"),
        ("grep", "", "grep -n name vendor/x/a.c"),
        ("cd", "", "cd vendor/x && ls"),
        ("cd-that-lasts", "vendor/x", "cd vendor/x && ls"),
        ("cd-to-the-top-one", "", "cd vendor; make"),
    ] {
        assert_eq!(context(&shell(session, folder, command)), "It is not ours.");
        assert_eq!(shell(session, folder, command), "", "{command}");
    }
    let read: Vec<Value> = world
        .logged("guide.delivered")
        .iter()
        .map(|delivered| delivered["read"].clone())
        .collect();
    let (file, folder) = ("vendor/x/a.c", "vendor/x");
    assert_eq!(read, [file, file, file, folder, folder, "vendor"]);
    for command in [
        "rg name",
        "rg name .",
        "grep -rn name .",
        "ls",
        "cat app/a.c",
        "cd app && ls",
        "cd app; make",
        "echo vendor/x/a.c",
        "cat \"$file\"",
    ] {
        assert_eq!(shell("s", "", command), "", "{command}");
    }
    let edited = world.edits("s", "vendor/x/a.c");
    assert_eq!(edited, "");
}

#[test]
fn a_guide_with_several_cues_comes_once_at_the_first_that_matches() {
    let world = World::new();
    world.put(
        "guides/both.md",
        "+++\ncue = \"About c.\"\npaths = [\"c/**\"]\ncommands = [\"python3 fix.py\"]\nreads = [\"c/**\"]\n+++\nMind c.\n",
    );
    world.put("c/a.c", "a");
    world.commits();
    let all_at_once = "cat c/a.c && python3 fix.py";
    let told = world.runs("all", all_at_once, || world.put("c/a.c", "b"));
    assert_eq!(context(&told), "Mind c.");
    assert_eq!(context(&world.ends("reads", "cat c/a.c")), "Mind c.");
    for session in ["all", "reads"] {
        assert_eq!(world.ends(session, NAMES_NO_PATH), "");
        assert_eq!(world.ends(session, "cat c/a.c"), "");
        assert_eq!(world.edits(session, "c/a.c"), "");
    }
    assert_eq!(
        world.logged("guide.delivered"),
        [
            json!({"session": "all", "guide": "both", "cue": "commands", "command": NAMES_NO_PATH, "body_words": 2}),
            json!({"session": "reads", "guide": "both", "cue": "reads", "read": "c/a.c", "body_words": 2}),
        ]
    );
}

#[test]
fn a_call_that_runs_a_command_and_changes_a_file_brings_the_guides_of_both() {
    let world = World::with_guides_on_a_command_and_a_read();
    world.commits();
    let command = "git worktree add ../b && python3 fix.py";
    let told = world.runs("s", command, || world.put("shared/x.rs", "changed"));
    assert_eq!(context(&told), "Name the tree.\n\nShare.");
}
