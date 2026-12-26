#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const CLAUDE: &str = "claude-code";
const CODEX: &str = "codex";
const EDITED: &str = "services/a/src/x.rs";

struct World(tempfile::TempDir);

impl World {
    fn of(files: &[(&str, &str)]) -> World {
        let world = World(tempfile::tempdir().unwrap());
        std::fs::create_dir(world.repo()).unwrap();
        let made = command_in_world("git", world.0.path())
            .args(["init", "-q", "-b", "main"])
            .current_dir(world.repo())
            .status()
            .unwrap();
        assert!(made.success());
        world.put(EDITED, "");
        for (file, text) in files {
            world.put(file, text);
        }
        world
    }

    fn repo(&self) -> PathBuf {
        self.0.path().canonicalize().unwrap().join("repo")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn command(&self, guides: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.0.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.0.path())
            .env("WF_STATE_DIR", self.0.path().join("state"))
            .env("HOOK_GUIDES", guides)
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in ["WF_UNIT", "WF_ATTEMPT", "WF_EFFECT"] {
            command.env_remove(name);
        }
        command
    }

    fn hears(&self, guides: &str, app: &str, folder: &str, mut input: Value) -> String {
        input["session_id"] = json!("s");
        input["cwd"] = json!(self.repo().join(folder));
        let mut child = self.command(guides, &["hook", app]).spawn().unwrap();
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
        answer["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    fn edits_with(&self, guides: &str, app: &str, folder: &str, file: &str) -> String {
        let file = self.repo().join(file);
        let (tool, input) = if app == CODEX {
            let file = file.display();
            let patch = format!("*** Begin Patch\n*** Update File: {file}\n@@\n+b\n*** End Patch");
            ("apply_patch", json!({"command": patch}))
        } else {
            ("Edit", json!({"file_path": file}))
        };
        let input = json!({
            "hook_event_name": "PostToolUse", "tool_name": tool, "tool_input": input,
            "tool_response": "",
        });
        self.hears(guides, app, folder, input)
    }

    fn edits(&self, app: &str, file: &str) -> String {
        self.edits_with("with-instructions", app, "", file)
    }

    fn compacts(&self) {
        let input = json!({"hook_event_name": "SessionStart", "source": "compact"});
        self.hears("with-instructions", CLAUDE, "", input);
    }

    fn list(&self, guides: &str) -> Value {
        let listed = self.command(guides, &["guides", "list", "--json"]).output();
        serde_json::from_slice(&listed.unwrap().stdout).unwrap()
    }
}

#[test]
fn claude_code_gets_a_subfolders_agents_md_it_skips_for_a_root_claude_md_once_a_context() {
    let world = World::of(&[
        ("CLAUDE.md", "Top."),
        ("services/a/AGENTS.md", "Mind the live service.\n"),
    ]);
    let given = "From services/a/AGENTS.md:\n\nMind the live service.";
    assert_eq!(world.edits_with("1", CLAUDE, "", EDITED), "");
    assert_eq!(world.edits(CLAUDE, "services/b/x.rs"), "");
    assert_eq!(world.edits(CLAUDE, EDITED), given);
    assert_eq!(world.edits(CLAUDE, EDITED), "");
    world.compacts();
    assert_eq!(world.edits(CLAUDE, EDITED), given);
    let used = world
        .command("with-instructions", &["guides", "used", "--json"])
        .output();
    let used: Value = serde_json::from_slice(&used.unwrap().stdout).unwrap();
    let used = &used["guides"][0];
    assert_eq!(
        (&used["name"], &used["cue"], &used["delivered"]),
        (
            &json!("services/a/AGENTS.md"),
            &json!("Instructions kept beside the code they are about."),
            &json!(2)
        )
    );
    assert_eq!(
        (&used["gone"], &used["got"]["sessions"]),
        (&json!(false), &json!(1))
    );
}

#[test]
fn only_what_the_app_does_not_load_itself_is_given() {
    for files in [
        &[
            ("CLAUDE.md", "Top."),
            ("services/a/CLAUDE.md", "@AGENTS.md"),
            ("services/a/AGENTS.md", "Mind."),
        ][..],
        &[
            ("CLAUDE.md", "@services/a/AGENTS.md"),
            ("services/a/AGENTS.md", "Mind."),
        ],
        &[
            ("services/a/CLAUDE.md", "Mind."),
            ("services/a/AGENTS.md", "Mind.\n"),
        ],
        &[("services/a/AGENTS.md", "Mind.")],
        &[("CLAUDE.md", "Top."), ("AGENTS.md", "Top of another app.")],
    ] {
        let world = World::of(files);
        world.put(
            ".cursor/rules/a.mdc",
            "---\nglobs: services/**\n---\nMissed.",
        );
        assert_eq!(
            world.edits(CLAUDE, EDITED),
            "From .cursor/rules/a.mdc:\n\nMissed.",
            "{files:?}"
        );
    }
}

#[test]
fn codex_gets_only_what_lies_below_the_folder_it_was_started_in() {
    let world = World::of(&[
        ("services/AGENTS.md", "Outer."),
        ("services/a/AGENTS.md", "Inner."),
        ("services/a/CLAUDE.md", "@AGENTS.md\n"),
    ]);
    let edits_in = |folder| world.edits_with("with-instructions", CODEX, folder, EDITED);
    assert_eq!(edits_in("services/a/src"), "");
    assert_eq!(edits_in("services"), "From services/a/AGENTS.md:\n\nInner.");
}

#[test]
fn nested_files_come_outermost_first() {
    let world = World::of(&[
        ("CLAUDE.md", "Top."),
        ("services/AGENTS.md", "Outer."),
        ("services/a/AGENTS.md", "Inner."),
        (
            "services/a/.cursor/rules/a.mdc",
            "---\nglobs: src/*.rs\n---\nRule.",
        ),
    ]);
    let given = [
        "From services/AGENTS.md:\n\nOuter.",
        "From services/a/.cursor/rules/a.mdc:\n\nRule.",
        "From services/a/AGENTS.md:\n\nInner.",
    ];
    assert_eq!(world.edits(CLAUDE, EDITED), given.join("\n\n"));
}

#[test]
fn a_rules_file_with_paths_reaches_a_session_of_another_app_that_edits_a_matching_file() {
    let world = World::of(&[
        (
            ".claude/rules/web/ts.md",
            "---\npaths: [\"web/**/*.{ts,tsx}\"]\n---\nType it.\n",
        ),
        (".claude/rules/mine.md", "---\npaths: web/**\n---\nMine.\n"),
        (".claude/rules/all.md", "Always."),
        (".gitignore", "mine.md\n"),
    ]);
    assert_eq!(world.edits(CODEX, "web/a/b.css"), "");
    assert_eq!(world.edits(CLAUDE, "web/a/b.ts"), "");
    assert_eq!(
        world.edits(CODEX, "web/a/b.ts"),
        "From .claude/rules/web/ts.md:\n\nType it."
    );
}

#[test]
fn a_file_that_codexs_override_replaces_is_not_given() {
    let world = World::of(&[
        ("services/a/AGENTS.md", "Old."),
        ("services/a/AGENTS.override.md", "New."),
    ]);
    assert_eq!(
        world.edits(CODEX, EDITED),
        "From services/a/AGENTS.override.md:\n\nNew."
    );
}

#[test]
fn a_file_over_the_guide_limit_is_given_as_its_path_its_headings_and_the_advice_to_read_it() {
    let long = format!(
        "# Live\n\nIt is live.\n\n## Restarts\n\n{}",
        "word ".repeat(640)
    );
    let world = World::of(&[("CLAUDE.md", "Top."), ("services/a/AGENTS.md", &long)]);
    let given = world.edits(CLAUDE, EDITED);
    assert!(
        given.starts_with("Read services/a/AGENTS.md before you go on."),
        "{given}"
    );
    assert!(
        given.ends_with("Its headings:\n# Live\n## Restarts"),
        "{given}"
    );
}

#[test]
fn a_file_changed_by_a_shell_command_brings_the_instructions_beside_it() {
    let world = World::of(&[("CLAUDE.md", "Top."), ("services/a/AGENTS.md", "Mind.")]);
    let call = |event: &str| {
        let input = json!({
            "hook_event_name": event, "tool_name": "Bash", "tool_use_id": "t",
            "tool_input": {"command": "python3 fix.py"}, "tool_response": {},
        });
        world.hears("with-instructions", CLAUDE, "", input)
    };
    assert_eq!(call("PreToolUse"), "");
    world.put(EDITED, "changed");
    assert_eq!(call("PostToolUse"), "From services/a/AGENTS.md:\n\nMind.");
}

#[test]
fn guides_list_shows_the_files_with_where_they_come_from_only_where_they_are_given() {
    let world = World::of(&[
        ("CLAUDE.md", "Top."),
        ("services/a/AGENTS.md", "Mind it."),
        (".claude/rules/ts.md", "---\npaths: web/**\n---\nType."),
    ]);
    assert_eq!(world.list("1")["instructions"], json!([]));
    assert_eq!(
        world.list("with-instructions")["instructions"],
        json!([
            {"path": ".claude/rules/ts.md", "about": ["web/**"], "read_by": ["claude_code"], "words": 1},
            {
                "path": "services/a/AGENTS.md", "about": ["services/a/**"],
                "read_by": ["codex", "cursor"], "words": 2,
            },
        ])
    );
    let shown = world
        .command("with-instructions", &["guides", "list"])
        .output();
    let shown = String::from_utf8(shown.unwrap().stdout).unwrap();
    assert!(
        shown.contains("services/a/AGENTS.md (2 words)\n    paths: services/a/**"),
        "{shown}"
    );
}
