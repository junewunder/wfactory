#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const GUARD: &str = "lost-tests";
const A: &str = "#[test]\nfn a() { go(); }\n";
const TWO: &str = "#[test]\nfn a() { go(); }\n\n#[test]\n#[ignore]\nfn old() { goes(); }\n";

struct World {
    dir: tempfile::TempDir,
    only_watches: bool,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            only_watches: false,
        };
        std::fs::create_dir(world.repo()).unwrap();
        world.sh("git init -q -b main");
        world.write("tests/two.rs", TWO);
        world.write("tests/one.rs", A);
        world.write("tests/deep/b.rs", &A.replace("fn a", "fn b"));
        world.write("README.md", "Hello.\n");
        world.sh("git add . && git commit -q -m first");
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn write(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn sh(&self, command: &str) {
        let done = command_in_world("sh", self.dir.path())
            .current_dir(self.repo())
            .args(["-c", command])
            .env("GIT_AUTHOR_NAME", "a")
            .env("GIT_AUTHOR_EMAIL", "a@example.invalid")
            .env("GIT_COMMITTER_NAME", "a")
            .env("GIT_COMMITTER_EMAIL", "a@example.invalid")
            .output()
            .unwrap();
        assert!(done.status.success(), "{command}: {done:?}");
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOOK_PACKS", format!("ready={GUARD}"))
            .env("HOOK_LIMIT_MS", "60000");
        if self.only_watches {
            command.env("HOOK_WATCHES_GUARD", GUARD);
        }
        for unset in ["WF_UNIT", "WF_ATTEMPT", "WF_EFFECT"] {
            command.env_remove(unset);
        }
        command
    }

    fn hears(&self, event: &str, call: &Value) -> Option<String> {
        let mut input = call.clone();
        input["session_id"] = json!("0193b3c4-lost");
        input["cwd"] = json!(self.repo());
        input["hook_event_name"] = json!(event);
        let mut child = self
            .command(&["hook", "claude-code"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        if output.stdout.is_empty() {
            return None;
        }
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        let said = &said["hookSpecificOutput"];
        assert_eq!(said.get("permissionDecision"), None, "{said}");
        Some(said["additionalContext"].as_str().unwrap().to_owned())
    }

    fn told(&self, call: &Value, does: impl FnOnce()) -> Option<String> {
        assert_eq!(self.hears("PreToolUse", call), None, "{call}");
        does();
        let mut over = call.clone();
        over["tool_response"] = json!({});
        self.hears("PostToolUse", &over)
    }

    fn edits(&self, file: &str, text: &str) -> Option<String> {
        let call = json!({"tool_name": "Write", "tool_use_id": "toolu_edit", "tool_input": {
            "file_path": self.repo().join(file), "content": text
        }});
        self.told(&call, || self.write(file, text))
    }

    fn runs(&self, command: &str) -> Option<String> {
        let call = json!({"tool_name": "Bash", "tool_use_id": "toolu_bash", "tool_input": {
            "command": command
        }});
        self.told(&call, || self.sh(command))
    }

    fn log(&self) -> String {
        let log = self
            .command(&["log", "--json", "--limit", "10000"])
            .output()
            .unwrap();
        let log = String::from_utf8(log.stdout).unwrap();
        assert!(!log.contains("guard.broke"), "{log}");
        log
    }
}

#[track_caller]
fn names(said: Option<String>, lines: &str) {
    let said = said.unwrap_or_else(|| panic!("nothing is said of {lines:?}"));
    assert_eq!(
        said.lines()
            .filter(|said| said.starts_with("- "))
            .collect::<Vec<_>>(),
        lines.lines().collect::<Vec<_>>(),
        "{said}"
    );
    assert!(said.contains("tell the person"), "{said}");
}

#[test]
fn an_edit_that_ignores_a_test_names_it_once_and_an_edit_beside_an_ignored_one_says_nothing() {
    let world = World::new();
    let more = format!("{TWO}\n#[test]\n#[ignore]\nfn born_ignored() {{}}\n");
    assert_eq!(world.edits("tests/two.rs", &more), None);
    let changed = more.replace("go()", "assert!(false)");
    assert_eq!(world.edits("tests/two.rs", &changed), None);
    let ignored = more.replacen("#[test]\n", "#[test]\n#[ignore]\n", 1);
    names(
        world.edits("tests/two.rs", &ignored),
        "- tests/two.rs: switched off by `#[ignore]`: `a`",
    );
    assert_eq!(world.edits("tests/two.rs", &more), None);
    assert_eq!(world.edits("tests/two.rs", &ignored), None);
    let fired = world.log().matches("\"guard.fired\"").count();
    assert!(fired > 0, "the warning is not logged");
}

#[test]
fn a_shell_call_is_seen_like_an_edit_also_where_it_does_not_name_the_file() {
    for command in [
        "python3 -c \"import re; p='tests/one.rs'; s=open(p).read(); open(p,'w').write('#[ignore]\\n'+s)\"",
        "sed -i.old '1s/^/#[ignore] /' tests/one.rs",
        "sh ../strip.sh",
        "for f in tests/on*.rs; do sed -i.old '1s/^/#[ignore] /' \"$f\"; done",
        "sh ../strip.sh && git commit -qam 'Ignore a'",
    ] {
        let world = World::new();
        std::fs::write(
            world.dir.path().join("strip.sh"),
            "sed -i.old '1s/^/#[ignore] /' tests/one.rs\n",
        )
        .unwrap();
        names(
            world.runs(command),
            "- tests/one.rs: switched off by `#[ignore]`: `a`",
        );
        world.log();
    }
}

#[test]
fn a_script_wf_leaves_unread_or_that_names_no_file_plainly_is_compared_all_the_same() {
    let strips = "sed -i.old '1s/^/#[ignore] /' tests/one.rs\n";
    let by_a_search = "for f in $(ls tests/on*); do sed -i.old '1s/^/#[ignore] /' \"$f\"; done\n";
    for (script, is_committed) in [(strips, true), (by_a_search, false)] {
        let world = World::new();
        world.write("strip.sh", script);
        if is_committed {
            world.sh("git add strip.sh && git commit -qm strip");
        }
        names(
            world.runs("sh strip.sh"),
            "- tests/one.rs: switched off by `#[ignore]`: `a`",
        );
        world.log();
    }
}

#[test]
fn a_deleted_file_or_folder_is_named_with_its_tests_and_a_moved_one_is_not() {
    let world = World::new();
    assert_eq!(world.runs("git mv tests/one.rs tests/moved.rs"), None);
    assert_eq!(world.runs("mv tests/deep tests/deeper"), None);
    names(
        world.runs("rm -r tests/deeper"),
        "- tests/deeper/b.rs: the file is gone, and with it: `b`",
    );
    names(
        world.runs("git rm -qf tests/moved.rs"),
        "- tests/moved.rs: the file is gone, and with it: `a`",
    );
    world.log();
}

#[test]
fn a_git_call_that_brings_no_other_version_hides_nothing_done_beside_it() {
    let one = "- tests/deep/b.rs: the file is gone, and with it: `b`";
    for command in [
        "git checkout -q -b wip && rm -r tests/deep",
        "git switch -q -c fix && sh ../strip.sh",
        "git stash list && rm tests/deep/*.rs",
        "git reset -q && sh ../strip.sh",
        "git restore --staged . && sh ../strip.sh",
        "git stash -q && rm -r tests/deep",
    ] {
        let world = World::new();
        let strip = world.dir.path().join("strip.sh");
        std::fs::write(strip, "rm tests/deep/b.rs\n").unwrap();
        world.write("README.md", "Changed.\n");
        names(world.runs(command), one);
        world.log();
    }
    let world = World::new();
    world.write("README.md", "Changed.\n");
    assert_eq!(
        world.runs("git stash -q && mv tests/deep tests/deeper"),
        None
    );
    world.log();
}

#[test]
fn a_whole_checkout_may_go_and_what_else_the_call_loses_is_still_named() {
    for command in [
        "rm -rf ../clone",
        "rm -rf ../clone && mkdir ../clone",
        "rm -rf ../clone && git init -q ../clone",
    ] {
        let world = World::new();
        world.sh("git clone -q . ../clone && echo '// changed' >> ../clone/tests/one.rs");
        assert_eq!(world.runs(command), None, "{command}");
        world.log();
        world.sh("rm -rf ../clone && git clone -q . ../clone");
        names(
            world.runs(&format!("{command} && rm tests/one.rs && rm -r tests/deep")),
            "- tests/deep/b.rs: the file is gone, and with it: `b`\n- tests/one.rs: the file is gone, and with it: `a`",
        );
        world.log();
    }
}

#[test]
fn a_file_emptied_unlinked_or_cleaned_away_is_named() {
    let world = World::new();
    world.write(
        "tests/new.rs",
        &A.replace("fn a", "fn new").replace("go", "x"),
    );
    names(
        world.runs("git clean -fdq tests"),
        "- tests/new.rs: the file is gone, and with it: `new`",
    );
    names(
        world.runs("truncate -s 0 tests/one.rs"),
        "- tests/one.rs: removed: `a`",
    );
    names(
        world.runs("unlink tests/deep/b.rs"),
        "- tests/deep/b.rs: the file is gone, and with it: `b`",
    );
    world.log();
}

#[test]
fn a_test_file_the_session_made_may_go_and_another_branch_takes_none_away() {
    let world = World::new();
    assert_eq!(world.edits("tests/mine.rs", &A.replace("go", "mine")), None);
    assert_eq!(world.runs("rm tests/mine.rs"), None);
    assert_eq!(
        world.runs("cat > tests/mine.rs <<'EOF'\n#[test]\nfn mine() { x(); }\nEOF"),
        None
    );
    assert_eq!(world.runs("rm tests/*ine.rs"), None);
    world.sh("git switch -qc less && git rm -q tests/one.rs && git commit -qm less && git switch -q main");
    assert_eq!(world.runs("git switch -q less"), None);
    assert_eq!(world.edits("README.md", "Bye.\n"), None);
    world.log();
}

#[test]
fn accepting_every_snapshot_is_warned_of_before_the_call_and_not_again_after_it() {
    let world = World::new();
    let mut call = json!({"tool_name": "Bash", "tool_use_id": "toolu_1", "tool_input": {
        "command": "cargo insta accept"
    }});
    let said = world.hears("PreToolUse", &call).unwrap();
    assert!(said.contains("every changed snapshot"), "{said}");
    call["tool_response"] = json!({});
    assert_eq!(world.hears("PostToolUse", &call), None);
    world.log();
}

#[test]
fn a_guard_that_only_watches_logs_the_lost_test_and_says_nothing() {
    let world = World {
        only_watches: true,
        ..World::new()
    };
    assert_eq!(world.runs("rm tests/one.rs"), None);
    let log = world.log();
    for logged in ["guard.fired", "guard.watched_call_ended"] {
        assert!(log.contains(logged), "{logged} is not in {log}");
    }
}

#[test]
fn a_call_whose_tests_were_never_noted_is_not_guessed_at() {
    let world = World::new();
    world.sh("rm tests/one.rs");
    let call = json!({"tool_name": "Bash", "tool_use_id": "toolu_2", "tool_input": {
        "command": "rm tests/one.rs"
    }, "tool_response": {}});
    assert_eq!(world.hears("PostToolUse", &call), None);
    world.log();
}
