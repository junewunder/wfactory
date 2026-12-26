#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use serde_json::{Value, json};
use test_services::command_in_world;

const ONE: &str = "session-one";
const TWO: &str = "session-two";
const GIT_THAT_COUNTS: &str =
    "#!/bin/sh\necho \"$*\" >> \"$GIT_CALLS\"\nexec \"$REAL_GIT\" \"$@\"\n";

static HOLDS_THE_DIGEST_OF_THE_FACTORY: LazyLock<PathBuf> = LazyLock::new(|| {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join("together_cache");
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

fn sh(folder: &Path, script: &str) {
    let ran = command_in_world("sh", folder)
        .args(["-ec", script])
        .current_dir(folder)
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", "a")
        .env("GIT_COMMITTER_EMAIL", "a@example.com")
        .output()
        .unwrap();
    assert!(ran.status.success(), "{script}: {ran:?}");
}

fn shell(id: &str, command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_use_id": id, "tool_input": {"command": command}, "tool_response": {}})
}

fn write(id: &str, file: &str) -> Value {
    json!({"tool_name": "Write", "tool_use_id": id, "tool_input": {"file_path": file}, "tool_response": {}})
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        sh(
            &world.repo(),
            "git init -q -b main; mkdir sub; for f in one two three four sub/five sub/six; do echo first > $f; done; git add .; git commit -qm first",
        );
        let git = world.folder("bin/git");
        std::fs::create_dir(git.parent().unwrap()).unwrap();
        os::write_program(&git, GIT_THAT_COUNTS).unwrap();
        world
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.folder("repo")
    }

    fn command(&self, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap();
        let real_git = std::env::split_paths(&path)
            .map(|folder| folder.join("git"))
            .find(|git| git.is_file())
            .unwrap();
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.folder(""))
            .env("WF_STATE_DIR", self.folder("state"))
            .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_THE_FACTORY)
            .env("HOOK_TOGETHER", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env("PATH", format!("{}:{path}", self.folder("bin").display()))
            .env("REAL_GIT", real_git)
            .env("GIT_CALLS", self.folder("git-calls"))
            .env_remove("HOOK_HANDLERS")
            .env_remove("HOOK_GUARDS")
            .env_remove("HOOK_START_LINES")
            .env_remove("CLAUDE_PID")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn hook(&self, session: &str, event: &str, fields: &Value) {
        self.hook_with(|_| {}, session, event, fields);
    }

    fn patched_by_codex(&self, session: &str, patch: &str, meanwhile: &str) {
        let call = json!({"tool_name": "apply_patch", "tool_use_id": "p", "tool_input": {"command": patch}, "tool_response": ""});
        self.hook_as("codex", |_| {}, session, "PreToolUse", &call);
        sh(&self.repo(), meanwhile);
        self.hook_as("codex", |_| {}, session, "PostToolUse", &call);
    }

    fn hook_with(&self, set: impl Fn(&mut Command), session: &str, event: &str, fields: &Value) {
        self.hook_as("claude-code", set, session, event, fields);
    }

    fn hook_as(
        &self,
        app: &str,
        set: impl Fn(&mut Command),
        session: &str,
        event: &str,
        fields: &Value,
    ) {
        let mut input =
            json!({"session_id": session, "cwd": self.repo(), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut command = self.command(&["hook", app]);
        set(&mut command);
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        let nothing = if app == "codex" { "{}\n" } else { "" };
        assert_eq!(String::from_utf8(output.stdout).unwrap(), nothing);
        assert_eq!(
            self.logged("'hook.failed', 'hook.panicked', 'hook.over_time'"),
            Vec::<String>::new()
        );
    }

    fn starts(&self, session: &str) {
        self.hook(session, "SessionStart", &json!({"source": "startup"}));
    }

    fn before(&self, session: &str, call: &Value) {
        self.hook(session, "PreToolUse", call);
    }

    fn after(&self, session: &str, call: &Value) {
        self.hook(session, "PostToolUse", call);
    }

    fn runs(&self, session: &str, script: &str) {
        let call = shell("only", "make it so");
        self.before(session, &call);
        sh(&self.repo(), script);
        self.after(session, &call);
    }

    fn note(&self, session: &str) -> Value {
        let output = self.command(&["--json", "note", session]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn whose(&self, session: &str) -> BTreeMap<String, String> {
        whose_in(&self.note(session))
    }

    fn whose_in_codex(&self, session: &str) -> BTreeMap<String, String> {
        let kept = self.folder(&format!("state/together/notes/codex.{session}.json"));
        whose_in(&serde_json::from_slice(&std::fs::read(kept).unwrap()).unwrap())
    }

    fn logged(&self, names: &str) -> Vec<String> {
        let log = self.folder("state/log.db");
        if !log.exists() {
            return Vec::new();
        }
        rusqlite::Connection::open(log)
            .unwrap()
            .prepare(&format!(
                "SELECT name || ' ' || fields FROM event WHERE name IN ({names}) ORDER BY rowid"
            ))
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn git_calls(&self) -> Vec<String> {
        let path = self.folder("git-calls");
        let calls = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(&path, "").unwrap();
        calls.lines().map(str::to_owned).collect()
    }
}

fn whose_in(note: &Value) -> BTreeMap<String, String> {
    let changed = note["changed"].as_array().cloned().unwrap_or_default();
    changed
        .iter()
        .map(|changed| {
            let whose = match changed["whose"].as_str() {
                Some(word) => word.to_owned(),
                None => changed["whose"]["one_of"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|session| session["id"].as_str().unwrap())
                    .collect::<Vec<_>>()
                    .join("|"),
            };
            (changed["path"].as_str().unwrap().to_owned(), whose)
        })
        .collect()
}

fn its<const N: usize>(paths: [&str; N]) -> BTreeMap<String, String> {
    all(paths, "its")
}

fn all<const N: usize>(paths: [&str; N], whose: &str) -> BTreeMap<String, String> {
    paths.map(|path| (path.to_owned(), whose.to_owned())).into()
}

#[test]
fn whatever_a_script_did_to_a_file_is_the_sessions() {
    let world = World::new();
    world.starts(ONE);
    world.runs(
        ONE,
        "echo more >> one; echo new > sub/new; rm two; echo more >> three; git commit -qm three three",
    );
    assert_eq!(world.whose(ONE), its(["one", "sub/new", "three", "two"]));
    let note = world.note(ONE);
    let content = |path: &str| {
        let changed = note["changed"].as_array().unwrap();
        let found = changed.iter().find(|changed| changed["path"] == path);
        found.unwrap()["content"].clone()
    };
    assert_eq!(content("two"), json!("deleted"));
    let new = "7aa7a5359173d05b63cfd682e3c38487f3cb4f7f1d60659fe59fab1505977d4c";
    assert_eq!(content("sub/new"), json!({"sha256": new}));

    world.runs(
        ONE,
        "git rm -q four; git commit -qm four; mv sub moved; git add -A; git commit -qm moved",
    );
    assert_eq!(
        world.whose(ONE),
        its([
            "four",
            "moved/five",
            "moved/new",
            "moved/six",
            "one",
            "sub/five",
            "sub/new",
            "sub/six",
            "three",
            "two"
        ])
    );
}

#[test]
fn a_note_says_after_which_calls_the_work_tree_was_looked_at() {
    let world = World::new();
    let looked = |world: &World| -> Vec<(String, bool)> {
        let note = world.note(ONE);
        let looks = note["looked_after"].as_array().cloned();
        looks
            .unwrap_or_default()
            .iter()
            .map(|look| {
                assert_eq!(look["work_tree"], json!(world.repo()));
                let call = look["call"].as_str().unwrap().to_owned();
                (call, look["had_ended"].as_bool().unwrap())
            })
            .collect()
    };
    let read = json!({"tool_name": "Read", "tool_use_id": "r", "tool_input": {"file_path": world.repo().join("one")}, "tool_response": {}});
    world.after(ONE, &read);
    assert_eq!(world.note(ONE)["read"].as_array().unwrap().len(), 1);
    assert_eq!(looked(&world), []);

    world.after(ONE, &shell("unheard", "make"));
    assert_eq!(looked(&world), [], "there was nothing to compare with");

    let in_the_background = json!({"tool_name": "Bash", "tool_use_id": "b", "tool_input": {"command": "make", "run_in_background": true}, "tool_response": {"backgroundTaskId": "b1"}});
    world.before(ONE, &in_the_background);
    world.after(ONE, &in_the_background);
    world.before(ONE, &shell("s", "make"));
    world.after(ONE, &shell("s", "make"));
    let told = [("b", false), ("s", true)].map(|(call, ended)| (call.to_owned(), ended));
    assert_eq!(looked(&world), told);
}

#[test]
fn a_file_changed_before_the_session_is_not_its_own_until_it_changes_it() {
    let world = World::new();
    sh(
        &world.repo(),
        "echo draft >> one; echo draft >> two; echo draft > new; rm three",
    );
    world.starts(ONE);
    world.runs(
        ONE,
        "touch one new; git add -A; git stash -q; git stash pop -q",
    );
    assert_eq!(world.whose(ONE), its([]));
    world.runs(ONE, "git commit -qam everything");
    assert_eq!(world.whose(ONE), its([]));
    world.runs(ONE, "echo more >> one");
    assert_eq!(world.whose(ONE), its(["one"]));
}

#[test]
fn a_session_whose_start_was_not_heard_gets_no_earlier_change() {
    let world = World::new();
    sh(&world.repo(), "echo draft >> one; rm two");
    world.runs(ONE, "echo more > sub/five; echo x > sub/seven");
    assert_eq!(world.whose(ONE), its(["sub/five", "sub/seven"]));
}

#[test]
fn a_file_two_overlapping_calls_could_have_changed_is_eithers() {
    let world = World::new();
    world.starts(ONE);
    world.starts(TWO);
    let call = shell("t", "make");
    world.before(ONE, &call);
    sh(&world.repo(), "echo alone >> one");
    world.before(TWO, &call);
    sh(
        &world.repo(),
        "echo both >> two; rm three; echo x > new; git commit -qm four --allow-empty",
    );
    world.after(TWO, &call);
    sh(&world.repo(), "echo alone >> four");
    world.after(ONE, &call);
    let either = format!("{ONE}|{TWO}");
    let mut ones = all(["new", "three", "two"], &either);
    assert_eq!(world.whose(TWO), ones);
    ones.extend(its(["four", "one"]));
    assert_eq!(world.whose(ONE), ones);

    world.runs(TWO, "echo again >> two");
    assert_eq!(world.whose(TWO)["two"], "its");
    assert_eq!(world.whose(ONE)["two"], either);
}

#[test]
fn a_call_that_edits_one_file_is_not_said_to_have_changed_another() {
    let world = World::new();
    world.starts(ONE);
    world.starts(TWO);
    world.before(ONE, &shell("s", "make"));
    world.before(TWO, &write("w", "two"));
    sh(&world.repo(), "echo x > one; echo x > two; rm three");
    world.after(TWO, &write("w", "two"));
    world.after(ONE, &shell("s", "make"));
    let either = format!("{ONE}|{TWO}");
    assert_eq!(world.whose(TWO), all(["two"], &either));
    let mut ones = its(["one", "three"]);
    ones.extend(all(["two"], &either));
    assert_eq!(world.whose(ONE), ones);
}

#[test]
fn a_codex_patch_changes_every_file_it_names_also_those_it_moves_away_or_deletes_and_no_other() {
    let world = World::new();
    let start = json!({"source": "startup"});
    world.hook_as("codex", |_| {}, TWO, "SessionStart", &start);
    world.patched_by_codex(
        TWO,
        "*** Begin Patch\n*** Update File: one\n@@\n-first\n+x\n*** Update File: two\n*** Move to: sub/moved\n@@\n-first\n+x\n*** Delete File: three\n*** End Patch",
        "echo x > one; rm two three; echo x > sub/moved; echo x > four; rm sub/six",
    );
    assert_eq!(
        world.whose_in_codex(TWO),
        its(["one", "sub/moved", "three", "two"])
    );
}

#[test]
fn a_change_made_between_calls_is_no_sessions() {
    let world = World::new();
    world.starts(ONE);
    world.runs(ONE, "echo x > made");
    sh(
        &world.repo(),
        "echo person >> one; rm two made; echo person > theirs; echo person >> sub/five; git commit -qm five sub/five; git rm -q sub/six; git commit -qm six sub/six",
    );
    world.runs(ONE, "echo x > beside; echo x > sub/beside");
    assert_eq!(world.whose(ONE), its(["beside", "made", "sub/beside"]));
    world.runs(ONE, "git commit -qam all");
    assert_eq!(world.whose(ONE), its(["beside", "made", "sub/beside"]));
}

#[test]
fn files_that_only_came_with_another_branch_are_not_the_sessions() {
    let world = World::new();
    sh(
        &world.repo(),
        "git switch -qc side; echo side >> one; echo side > two; git commit -qam side; git switch -q main",
    );
    world.starts(ONE);
    world.runs(ONE, "git merge -q side; git switch -q side; echo x >> three; git commit -qam three; git switch -q main");
    assert_eq!(world.whose(ONE), its(["three"]));
}

#[test]
fn a_call_that_never_answered_leaves_only_a_perhaps() {
    let world = World::new();
    world.starts(ONE);
    world.before(ONE, &shell("refused", "make"));
    sh(&world.repo(), "echo x >> one");
    world.hook(ONE, "UserPromptSubmit", &json!({"prompt": "go on"}));
    sh(&world.repo(), "echo x >> two");
    world.runs(ONE, "echo x >> three");
    let mut expected = its(["three"]);
    expected.extend(all(["one"], "perhaps_its"));
    assert_eq!(world.whose(ONE), expected);

    world.before(ONE, &shell("refused again", "make"));
    world.runs(ONE, "echo x >> four");
    sh(&world.repo(), "echo person >> sub/five");
    world.runs(TWO, "echo x >> sub/six");
    assert_eq!(world.whose(ONE)["four"], "its");
    assert_eq!(world.whose(ONE)["sub/five"], "perhaps_its");
    assert_ne!(world.whose(TWO)["sub/six"], "its");
}

#[test]
fn a_call_whose_beginning_was_missed_leaves_only_a_perhaps() {
    let world = World::new();
    world.starts(ONE);
    sh(&world.repo(), "echo x >> one");
    world.after(ONE, &shell("t", "make"));
    assert_eq!(world.whose(ONE), all(["one"], "perhaps_its"));
}

#[test]
fn reads_come_from_the_read_tool_and_from_the_files_a_command_names() {
    let world = World::new();
    world.starts(ONE);
    let read = json!({"tool_name": "Read", "tool_input": {"file_path": world.repo().join("one")}, "tool_response": {}});
    world.after(ONE, &read);
    world.after(
        ONE,
        &shell("t", "cd sub && head -n 3 five missing; cat six | wc"),
    );
    let note = world.note(ONE);
    let files: Vec<PathBuf> = note["read"]
        .as_array()
        .unwrap()
        .iter()
        .map(|read| PathBuf::from(read["file"].as_str().unwrap()))
        .collect();
    let expected = ["one", "sub/five", "sub/six"].map(|name| world.repo().join(name));
    assert_eq!(files, expected);
    assert_eq!(note["changed"], json!([]));
}

#[test]
fn with_40_000_files_a_read_starts_no_git_and_a_call_looks_once_and_opens_only_what_moved() {
    let world = World::new();
    sh(
        &world.repo(),
        "for d in $(seq 200); do mkdir -p many/$d; done; seq 40000 | awk '{ f = \"many/\" ($1 % 200 + 1) \"/\" $1; print $1 > f; close(f) }'; git add .; git commit -qm many; for n in $(seq 50); do echo draft >> many/1/$((n * 200)); done",
    );
    world.starts(ONE);
    world.git_calls();
    for quiet in [
        shell("t", "ls -la many/1 | head"),
        json!({"tool_name": "Read", "tool_input": {"file_path": "one"}, "tool_response": {}}),
    ] {
        world.before(ONE, &quiet);
        world.after(ONE, &quiet);
    }
    assert_eq!(world.git_calls(), [""; 0]);

    let call = shell("t", "make");
    world.before(ONE, &call);
    let before = world.git_calls();
    sh(
        &world.repo(),
        "echo x >> many/7/6; echo x >> one; git commit -qm one one; rm many/9/8",
    );
    world.git_calls();
    world.after(ONE, &call);
    let looks =
        |calls: &[String], what: &str| calls.iter().filter(|call| call.contains(what)).count();
    let after = world.git_calls();
    assert_eq!(before, [""; 0]);
    assert_eq!(looks(&after, " status "), 1, "{after:?}");
    assert_eq!(looks(&after, "diff-tree"), 1, "{after:?}");
    assert_eq!(after.len(), 2, "{after:?}");
    assert_eq!(world.whose(ONE), its(["many/7/6", "many/9/8", "one"]));
    let looked = world.logged("'together.looked'");
    let last = looked.last().unwrap();
    assert!(last.contains("\"opened\":2"), "{looked:?}");
}

#[test]
fn without_a_named_state_directory_a_read_starts_no_git_in_the_main_checkout_or_a_linked_tree() {
    let world = World::new();
    sh(
        &world.repo(),
        "echo .wf > .git/info/exclude; git worktree add -q ../linked",
    );
    for (session, name) in [(ONE, "repo"), (TWO, "linked")] {
        let folder = world.folder(name);
        let from_there = |command: &mut Command| {
            command
                .env_remove("WF_STATE_DIR")
                .current_dir(folder.join("sub"));
        };
        let hears = |event: &str, mut fields: Value| {
            fields["cwd"] = json!(folder);
            world.hook_with(from_there, session, event, &fields);
        };
        hears("SessionStart", json!({"source": "startup"}));
        world.git_calls();
        for quiet in [
            shell("t", "ls -la sub | head"),
            json!({"tool_name": "Read", "tool_input": {"file_path": "one"}, "tool_response": {}}),
        ] {
            hears("PreToolUse", quiet.clone());
            hears("PostToolUse", quiet);
        }
        assert_eq!(world.git_calls(), [""; 0], "{name}");
        let note = world
            .repo()
            .join(format!(".wf/together/notes/claude-code.{session}.json"));
        let note: Value = serde_json::from_slice(&std::fs::read(note).unwrap()).unwrap();
        assert_eq!(note["read"][0]["file"], json!(folder.join("one")));
        assert!(!world.folder("linked/.wf").exists());
    }
}

#[test]
fn what_a_command_in_the_background_may_have_changed_is_never_another_sessions_alone() {
    let world = World::new();
    world.starts(ONE);
    world.starts(TWO);
    let mut asked = shell("b", "make");
    asked["tool_input"]["run_in_background"] = json!(true);
    let mut sent_there_later = shell("c", "make");
    sent_there_later["tool_response"] = json!({"backgroundTaskId": "b1"});
    let either = format!("{ONE}|{TWO}");
    for (left_running, file) in [(asked, "one"), (sent_there_later, "two")] {
        world.before(ONE, &left_running);
        world.after(ONE, &left_running);
        world.hook(ONE, "Stop", &json!({"stop_hook_active": false}));
        world.hook(ONE, "UserPromptSubmit", &json!({"prompt": "go on"}));

        world.runs(TWO, &format!("echo x >> {file}"));
        assert_eq!(world.whose(TWO)[file], either);
        assert_eq!(world.whose(ONE)[file], either);

        let alone = format!("made-while-no-call-ran-{file}");
        sh(&world.repo(), &format!("echo x > {alone}"));
        world.runs(ONE, "true");
        assert_eq!(world.whose(ONE)[&alone], "perhaps_its");
        assert!(!world.whose(TWO).contains_key(&alone));

        world.hook(ONE, "SessionEnd", &json!({}));
        world.runs(TWO, &format!("echo x >> after-{file}"));
        assert_eq!(world.whose(TWO)[&format!("after-{file}")], "its");
    }
}

#[test]
fn a_background_command_whose_beginning_was_missed_is_still_one_that_may_run() {
    let world = World::new();
    world.starts(ONE);
    let mut left_running = shell("b", "make");
    left_running["tool_input"]["run_in_background"] = json!(true);
    world.after(ONE, &left_running);
    world.runs(TWO, "echo x >> one");
    assert_eq!(world.whose(TWO)["one"], format!("{ONE}|{TWO}"));
}

#[test]
fn a_note_is_its_owners_alone_and_can_be_deleted() {
    let world = World::new();
    world.starts(ONE);
    world.runs(ONE, "echo x >> one");
    world.runs(TWO, "echo x >> two");
    let folder = world.folder("state/together");
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&folder), 0o700);
    for note in folder.join("notes").read_dir().unwrap() {
        assert_eq!(mode(&note.unwrap().path()), 0o600);
    }
    let forgets = || {
        let output = world
            .command(&["--json", "forget-note", ONE])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    assert_eq!(forgets(), "true");
    assert_eq!(world.note(ONE), Value::Null);
    assert_eq!(world.whose(TWO), its(["two"]));
    assert_eq!(forgets(), "false");
}

#[test]
fn the_state_is_opened_only_for_a_call_that_may_touch_files_or_one_still_awaited() {
    let world = World::new();
    let opens = |event: &str, fields: &Value| {
        for file in ["log.db", "log.db-wal", "log.db-shm"] {
            let _ = std::fs::remove_file(world.folder("state").join(file));
        }
        world.hook(ONE, event, fields);
        world.folder("state/log.db").exists()
    };
    let prompt = json!({"prompt": "go on"});
    let stop = json!({"stop_hook_active": false});
    let make = shell("t", "make");
    let lists = shell("l", "ls");
    let reads = shell("r", "cat one");
    world.starts(ONE);
    assert!(!opens("UserPromptSubmit", &prompt));
    assert!(!opens("PreToolUse", &lists));
    assert!(!opens("PostToolUse", &lists));
    assert!(!opens("PreToolUse", &reads));
    assert!(opens("PostToolUse", &reads));
    assert!(opens("PreToolUse", &make));
    assert!(opens("PostToolUse", &make));
    assert!(!opens("Stop", &stop));

    assert!(opens("PreToolUse", &make));
    assert!(opens("UserPromptSubmit", &prompt));
    assert!(!opens("UserPromptSubmit", &prompt));
}

#[test]
fn a_lanes_session_gets_no_note() {
    let world = World::new();
    let in_a_lane = |command: &mut Command| {
        command.env("WF_UNIT", "7");
    };
    let call = shell("t", "make");
    world.hook_with(
        in_a_lane,
        ONE,
        "SessionStart",
        &json!({"source": "startup"}),
    );
    world.hook_with(in_a_lane, ONE, "PreToolUse", &call);
    sh(&world.repo(), "echo x >> one");
    world.hook_with(in_a_lane, ONE, "PostToolUse", &call);
    assert!(!world.folder("state/together").exists());
}
