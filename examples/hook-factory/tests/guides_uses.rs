#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const STEP: [(&str, &str); 3] = [("WF_UNIT", "1"), ("WF_ATTEMPT", "2"), ("WF_EFFECT", "7")];
const BODY: &str = "Close each stream.";
const TWO_VERSIONS_FOR_CARGO: &str = r#"
[[package]]
name = "old"
version = "0.1.0"
dependencies = ["serde 1.0.9"]

[[package]]
name = "new"
version = "0.1.0"
dependencies = ["serde 2.0.1"]

[[package]]
name = "serde"
version = "1.0.9"
source = "registry+x"

[[package]]
name = "serde"
version = "2.0.1"
source = "registry+x"
"#;

struct World {
    dir: tempfile::TempDir,
}

fn guide_on(package: &str) -> String {
    format!("+++\ncue = \"When it applies.\"\nuses = [\"{package}\"]\n+++\n{BODY}\n")
}

fn serde_locked_at(version: &str) -> String {
    format!("[[package]]\nname = \"serde\"\nversion = \"{version}\"\nsource = \"registry+x\"\n")
}

impl World {
    fn of(files: &[(&str, &str)]) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.root()).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        for (file, text) in files {
            world.put(file, text);
        }
        world.git(&["add", "-A"]);
        world.git(&["commit", "-qm", "first"]);
        world
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.root().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let ran = command_in_world("git", self.dir.path())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(self.root())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.root())
            .env("HOME", self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("config"))
            .env("HOOK_GUIDES", "1")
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

    fn hears(&self, mut hook: Command, session: &str, mut input: Value) -> String {
        input["session_id"] = json!(session);
        input["cwd"] = json!(self.root());
        let mut child = hook.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        if output.stdout.is_empty() {
            return String::new();
        }
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        let told = &answer["hookSpecificOutput"]["additionalContext"];
        told.as_str().unwrap().to_owned()
    }

    fn edited(&self, session: &str, file: &str) -> String {
        self.edited_by(self.command(&["hook", "claude-code"]), session, file)
    }

    fn edited_by(&self, hook: Command, session: &str, file: &str) -> String {
        let input = json!({
            "hook_event_name": "PostToolUse", "tool_name": "Edit",
            "tool_input": {"file_path": self.root().join(file)}, "tool_response": {},
        });
        self.hears(hook, session, input)
    }

    fn asks(&self, args: &[&str]) -> Output {
        self.command(&[&["guides"], args].concat())
            .output()
            .unwrap()
    }

    fn answers(&self, args: &[&str]) -> Value {
        let answered = self.asks(&[args, &["--json"]].concat());
        assert!(answered.status.success(), "{answered:?}");
        serde_json::from_slice(&answered.stdout).unwrap()
    }
}

#[test]
fn an_edit_of_a_file_that_imports_the_package_brings_its_guide_wherever_the_file_is() {
    let world = World::of(&[
        ("guides/streams.md", &guide_on("streams")),
        (
            "web/deep/a.ts",
            "import { x } from \"streams/core\";\nx();\n",
        ),
        (
            "web/other.ts",
            "import { x } from \"streams-utils\";\nx(\"streams\");\n",
        ),
        ("tools/a.py", "from streams.core import x\n"),
        ("src/a.rs", "use streams::x;\n"),
        ("docs/a.md", "import { x } from \"streams\"\n"),
    ]);
    for file in ["web/other.ts", "docs/a.md"] {
        assert_eq!(world.edited("s", file), "", "{file}");
    }
    for file in ["web/deep/a.ts", "tools/a.py", "src/a.rs"] {
        assert_eq!(world.edited(file, file), BODY, "{file}");
        assert_eq!(world.edited(file, file), "", "{file}: only once");
    }
    let mut in_a_lane = world.command(&["hook", "claude-code"]);
    in_a_lane.envs(STEP);
    assert_eq!(world.edited_by(in_a_lane, "lane", "src/a.rs"), BODY);
    let used = world.answers(&["used"]);
    assert!(used.to_string().contains("\"by\":\"streams\""), "{used}");
}

#[test]
fn an_import_is_found_when_the_edit_removed_it_and_not_when_it_was_never_there() {
    let world = World::of(&[
        ("guides/streams.md", &guide_on("streams")),
        ("a.ts", "import { x } from \"streams\";\nx();\n"),
        ("b.ts", "y();\n"),
    ]);
    world.put("a.ts", "y();\n");
    world.put("b.ts", "z();\n");
    assert_eq!(world.edited("s", "b.ts"), "");
    assert_eq!(world.edited("s", "a.ts"), BODY);
}

#[test]
fn an_edit_that_adds_the_package_to_a_manifest_brings_its_guide_and_another_does_not() {
    let had_it = "{\"dependencies\": {\"streams\": \"1\"}}";
    let world = World::of(&[
        ("guides/streams.md", &guide_on("streams")),
        ("a/package.json", had_it),
        ("b/package.json", "{}"),
        ("Cargo.toml", "[package]\nname = \"a\"\n"),
        ("pyproject.toml", "[project]\nname = \"a\"\n"),
    ]);
    world.put(
        "a/package.json",
        "{\"dependencies\": {\"streams\": \"1\", \"b\": \"1\"}}",
    );
    assert_eq!(world.edited("s", "a/package.json"), "");
    world.put("b/package.json", had_it);
    world.put(
        "Cargo.toml",
        "[package]\nname = \"a\"\n[dependencies]\nstreams = \"1\"\n",
    );
    world.put(
        "pyproject.toml",
        "[project]\nname = \"a\"\ndependencies = [\"streams>=1\"]\n",
    );
    for file in ["b/package.json", "Cargo.toml", "pyproject.toml"] {
        assert_eq!(world.edited(file, file), BODY, "{file}");
    }
}

#[test]
fn a_shell_command_that_changes_such_a_file_brings_the_guide_too() {
    let world = World::of(&[
        ("guides/streams.md", &guide_on("streams")),
        ("a.ts", "import { x } from \"streams\";\n"),
    ]);
    let command = "echo 'x();' >> a.ts";
    let of = |event: &str| {
        json!({
            "hook_event_name": event, "tool_name": "Bash", "tool_use_id": "t",
            "tool_input": {"command": command}, "tool_response": {},
        })
    };
    let hook = || world.command(&["hook", "claude-code"]);
    assert_eq!(world.hears(hook(), "s", of("PreToolUse")), "");
    world.put("a.ts", "import { x } from \"streams\";\nx();\n");
    assert_eq!(world.hears(hook(), "s", of("PostToolUse")), BODY);
}

#[test]
fn a_guide_on_a_version_the_repo_no_longer_has_is_not_given_and_fails_the_check() {
    let world = World::of(&[
        ("guides/serde.md", &guide_on("serde@1")),
        ("src/a.rs", "use serde::Serialize;\n"),
        ("Cargo.lock", &serde_locked_at("2.0.1")),
    ]);
    assert_eq!(world.edited("s", "src/a.rs"), "");
    let tried = world.answers(&["try", "--edit", "src/a.rs"]);
    let why = tried["not_given"][0]["why"].as_str().unwrap();
    assert!(why.contains("serde 2.0.1"), "{why}");
    let checked = world.asks(&["check"]);
    let said = String::from_utf8(checked.stderr).unwrap();
    assert!(!checked.status.success());
    assert!(
        said.contains("guides/serde.md: it is about serde@1, a version the repo no longer has: Cargo.lock has 2.0.1"),
        "{said}"
    );
    world.put("Cargo.lock", &serde_locked_at("1.0.9"));
    assert_eq!(world.edited("s", "src/a.rs"), BODY);
    assert_eq!(world.answers(&["check"])["unsure"], json!([]));
}

#[test]
fn of_two_versions_the_one_the_edited_package_uses_counts() {
    let world = World::of(&[
        ("guides/serde.md", &guide_on("serde@1")),
        ("Cargo.lock", TWO_VERSIONS_FOR_CARGO),
        ("old/Cargo.toml", "[package]\nname = \"old\"\n"),
        ("old/src/a.rs", "use serde::Serialize;\n"),
        ("new/Cargo.toml", "[package]\nname = \"new\"\n"),
        ("new/src/a.rs", "use serde::Serialize;\n"),
    ]);
    assert_eq!(world.edited("s", "new/src/a.rs"), "");
    assert_eq!(world.edited("s", "old/src/a.rs"), BODY);
    assert!(world.asks(&["check"]).status.success());
}

#[test]
fn with_no_lock_file_a_guide_with_a_version_says_which_it_was_written_for() {
    let world = World::of(&[
        ("guides/serde.md", &guide_on("serde@1")),
        ("src/a.rs", "use serde::Serialize;\n"),
    ]);
    let told = world.edited("s", "src/a.rs");
    assert!(
        told.starts_with(BODY) && told.contains("written for serde@1"),
        "{told}"
    );
    let tried = world.answers(&["try", "--edit", "src/a.rs"]);
    assert_eq!(tried["text"], json!(told));
    assert_eq!(world.answers(&["check"])["unsure"][0]["name"], "serde@1");
}

#[test]
fn a_cue_that_names_a_path_in_a_package_fails_the_check() {
    let world = World::of(&[("guides/streams.md", &guide_on("streams/core"))]);
    let checked = world.asks(&["check"]);
    assert!(!checked.status.success());
    let said = String::from_utf8(checked.stderr).unwrap();
    assert!(said.contains("in uses, \"streams/core\""), "{said}");
}
