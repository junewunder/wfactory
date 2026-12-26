#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const A: &str = "session-a";
const B: &str = "session-b";
const ASKED_OF_A: &str = "Write the guide to folding paper";
const SWEEP: &str = "git add -A && git commit -m x";
const GUARDS: &str = "ready=earlier-edits-untouched+earlier-edits-mixed";

struct World {
    dir: tempfile::TempDir,
}

#[derive(Debug, PartialEq, Eq)]
enum Said {
    Nothing,
    Refusal(String),
    Warning(String),
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        world.sh("git init -q -b main; mkdir docs; for f in a b c docs/a.md docs/b.md; do echo first > $f; done; git add .; git commit -qm first");
        let made = world.command(&["job", "sweep"]).output().unwrap();
        assert!(made.status.success(), "{made:?}");
        let projects = world.top().join(".claude/projects/-repo");
        std::fs::create_dir_all(&projects).unwrap();
        let line = json!({
            "type": "user", "uuid": "u", "sessionId": A, "timestamp": "2026-01-01T00:00:00Z",
            "message": {"role": "user", "content": ASKED_OF_A},
        });
        std::fs::write(projects.join(format!("{A}.jsonl")), line.to_string()).unwrap();
        world
    }

    fn with_both_begun() -> World {
        let world = World::new();
        world.starts(A);
        world.starts(B);
        world
    }

    fn with_a_file_of_each() -> World {
        let world = World::with_both_begun();
        world.does(A, "echo as >> docs/a.md");
        world.does(B, "echo bs >> docs/b.md");
        world
    }

    fn top(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn repo(&self) -> PathBuf {
        self.top().join("repo")
    }

    fn sh(&self, script: &str) -> String {
        let ran = command_in_world("sh", self.dir.path())
            .args(["-ec", script])
            .current_dir(self.repo())
            .env("GIT_AUTHOR_NAME", "a")
            .env("GIT_AUTHOR_EMAIL", "a@example.com")
            .env("GIT_COMMITTER_NAME", "a")
            .env("GIT_COMMITTER_EMAIL", "a@example.com")
            .env("GIT_EDITOR", "echo mine >")
            .output()
            .unwrap();
        assert!(ran.status.success(), "{script}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.top())
            .env("WF_STATE_DIR", self.top().join("state"))
            .env("HOOK_HANDLERS", "looks-first")
            .env("HOOK_TOGETHER", "1")
            .env("HOOK_PACKS", GUARDS)
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CLAUDE_PID")
            .env_remove("HOOK_GUARDS")
            .env_remove("HOOK_READY_GUARDS")
            .env_remove("HOOK_START_LINES")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn hook(&self, session: &str, event: &str, fields: &Value) -> Option<Value> {
        let mut input =
            json!({"session_id": session, "cwd": self.repo(), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut child = self.command(&["hook", "claude-code"]).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        let broke = self.logged(&["guard.broke", "hook.failed", "hook.panicked"]);
        assert_eq!(broke, Vec::<Value>::new());
        (!output.stdout.is_empty()).then(|| serde_json::from_slice(&output.stdout).unwrap())
    }

    fn logged(&self, names: &[&str]) -> Vec<Value> {
        let log = rusqlite::Connection::open(self.top().join("state/log.db")).unwrap();
        let mut found = log
            .prepare("SELECT name, fields FROM event ORDER BY rowid")
            .unwrap();
        found
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(|row| row.unwrap())
            .filter(|(name, _): &(String, String)| names.contains(&name.as_str()))
            .map(|(_, fields)| serde_json::from_str(&fields).unwrap())
            .collect()
    }

    fn starts(&self, session: &str) {
        assert_eq!(
            self.hook(session, "SessionStart", &json!({"source": "startup"})),
            None
        );
    }

    fn ends(&self, session: &str) {
        self.hook(session, "SessionEnd", &json!({"reason": "other"}));
    }

    fn does(&self, session: &str, script: &str) {
        self.begins(session, script);
        self.sh(script);
        self.finishes(session, script);
    }

    fn begins(&self, session: &str, id: &str) {
        let call =
            json!({"tool_name": "Bash", "tool_use_id": id, "tool_input": {"command": "make"}});
        assert_eq!(self.hook(session, "PreToolUse", &call), None);
    }

    fn finishes(&self, session: &str, id: &str) {
        let call = json!({"tool_name": "Bash", "tool_use_id": id, "tool_input": {"command": "make"}, "tool_response": {}});
        assert_eq!(self.hook(session, "PostToolUse", &call), None);
    }

    fn before(&self, session: &str, command: &str) -> Said {
        let call = json!({"tool_name": "Bash", "tool_use_id": command, "tool_input": {"command": command}});
        let Some(said) = self.hook(session, "PreToolUse", &call) else {
            return Said::Nothing;
        };
        let said = &said["hookSpecificOutput"];
        let text = |field: &str| said[field].as_str().unwrap().to_owned();
        if said["permissionDecision"] == "deny" {
            Said::Refusal(text("permissionDecisionReason"))
        } else {
            Said::Warning(text("additionalContext"))
        }
    }

    fn refusal(&self, session: &str, command: &str) -> String {
        match self.before(session, command) {
            Said::Refusal(text) => text,
            said => panic!("{command}: {said:?}"),
        }
    }

    fn warning(&self, session: &str, command: &str) -> String {
        match self.before(session, command) {
            Said::Warning(text) => text,
            said => panic!("{command}: {said:?}"),
        }
    }

    fn passes(&self, session: &str, command: &str) {
        assert_eq!(self.before(session, command), Said::Nothing, "{command}");
    }

    fn runs_the_offers(&self, refusal: &str) {
        let offered: Vec<&str> = refusal
            .split('`')
            .filter(|text| {
                (text.starts_with("git add") || text.starts_with("git commit"))
                    && !text.ends_with("--")
            })
            .collect();
        assert!(!offered.is_empty(), "{refusal}");
        for command in offered {
            self.sh(command);
        }
    }

    fn last_commit(&self) -> String {
        self.sh("git show --name-only --format= HEAD")
    }
}

fn has(said: &str, words: &[&str]) {
    for word in words {
        assert!(said.contains(word), "no {word:?} in {said}");
    }
}

#[test]
fn a_sweep_is_refused_and_the_command_it_is_given_commits_only_the_sessions_own_file() {
    let world = World::with_a_file_of_each();
    let said = world.refusal(B, SWEEP);
    has(
        &said,
        &[
            "still changing",
            &format!("docs/a.md (the session asked \"{ASKED_OF_A}\")"),
            "`git add -- docs/b.md`",
            "`git commit -- docs/b.md`",
        ],
    );
    world.runs_the_offers(&said);
    assert_eq!(world.last_commit(), "docs/b.md\n");
    assert_eq!(world.sh("git status --porcelain"), " M docs/a.md\n");
    assert_eq!(world.sh("cat docs/a.md"), "first\nas\n");
}

#[test]
fn a_commit_of_only_its_own_file_passes_while_the_other_session_is_open() {
    let world = World::with_a_file_of_each();
    world.passes(B, "git add docs/b.md && git commit");
    world.passes(B, "git commit -m x -- docs/b.md");
    world.passes(B, "git add docs/b.md && git commit -m x");
    world.ends(A);
    world.passes(B, SWEEP);
}

#[test]
fn a_file_the_other_session_staged_is_caught_at_a_plain_commit() {
    let world = World::with_a_file_of_each();
    world.does(A, "git add docs/a.md");
    world.does(B, "git add docs/b.md");
    let said = world.refusal(B, "git commit -m x");
    has(&said, &["still changing", "docs/a.md"]);
    world.runs_the_offers(&said);
    assert_eq!(world.last_commit(), "docs/b.md\n");
    assert_eq!(world.sh("git diff --cached --name-only"), "docs/a.md\n");
}

#[test]
fn a_file_both_changed_is_named_as_shared_and_as_one_that_cannot_be_divided() {
    let world = World::with_a_file_of_each();
    world.does(A, "echo as >> c");
    world.does(B, "echo bs >> c");
    let said = world.refusal(B, SWEEP);
    has(
        &said,
        &[
            "both changed it: c (the session asked",
            "cannot be divided here",
            "`git commit -- docs/b.md`",
            "they are shared: c.",
        ],
    );
    assert_eq!(world.logged(&["guard.fired"]).len(), 1);
    let said = world.warning(B, "git add c docs/b.md");
    has(&said, &["both changed it: c", "cannot be divided here"]);
}

#[test]
fn an_earlier_change_and_one_of_the_other_session_get_one_refusal_that_says_both() {
    let world = World::new();
    world.sh("echo earlier >> a");
    world.starts(A);
    world.starts(B);
    world.does(A, "echo as >> docs/a.md");
    world.does(B, "echo bs >> docs/b.md");
    let said = world.refusal(B, SWEEP);
    has(
        &said,
        &[
            "before this session began and what the session never touched: a.",
            "still changing and this one is not known to have changed: docs/a.md",
            "`git add -- docs/b.md`",
        ],
    );
    let fired = world.logged(&["guard.fired"]);
    assert_eq!(fired.len(), 1, "{fired:?}");
    assert_eq!(fired[0]["guard"], "earlier-edits-untouched");
    assert!(!fired[0].to_string().contains(ASKED_OF_A), "{fired:?}");
}

#[test]
fn what_a_session_committed_or_took_back_is_no_longer_its_claim_on_the_file() {
    let world = World::with_both_begun();
    world.does(A, "echo as >> a; echo as >> c; git commit -qm as a");
    world.does(A, "git checkout -q -- c");
    world.does(B, "echo bs >> a; echo bs >> c");
    world.passes(B, SWEEP);
    let said = world.refusal(A, "git add a");
    has(
        &said,
        &["known to have changed: a (the claude-code session session-"],
    );
}

#[test]
fn a_change_from_before_the_session_that_is_the_other_sessions_is_said_to_be() {
    let world = World::new();
    world.starts(A);
    world.does(A, "echo as >> a");
    world.starts(B);
    world.does(B, "echo bs >> b");
    let said = world.refusal(B, SWEEP);
    has(
        &said,
        &["still changing and this one is not known to have changed: a ("],
    );
    assert!(!said.contains("before this session began"), "{said}");
    world.does(A, "echo more >> a");
    has(
        &world.refusal(B, "git add a"),
        &["known to have changed: a ("],
    );
}

#[test]
fn what_no_session_or_perhaps_the_other_changed_is_left_out_of_the_offer_and_said() {
    let world = World::with_both_begun();
    world.does(A, "echo as >> docs/a.md");
    world.sh("echo persons >> c");
    world.begins(A, "long");
    world.does(B, "echo bs >> b");
    world.passes(B, "git add b && git commit -m x");
    let said = world.refusal(B, SWEEP);
    has(
        &said,
        &[
            "and of another ran: b.",
            "no open session is known to have changed them: c.",
        ],
    );
    world.finishes(A, "long");
    world.does(B, "echo bs >> b");
    has(&world.refusal(B, SWEEP), &["`git add -- b`"]);
}

#[test]
fn a_file_one_session_edited_by_name_while_a_long_call_of_the_other_ran_is_that_sessions() {
    let world = World::with_both_begun();
    let edits = |session: &str, file: &str| {
        let path = world.repo().join(file);
        let call = json!({"tool_name": "Write", "tool_use_id": file, "tool_input": {"file_path": path}, "tool_response": {}});
        assert_eq!(world.hook(session, "PreToolUse", &call), None);
        world.sh(&format!("echo {session} >> {file}"));
        assert_eq!(world.hook(session, "PostToolUse", &call), None);
    };
    world.begins(B, "long");
    edits(A, "docs/a.md");
    world.finishes(B, "long");
    world.begins(A, "long");
    edits(B, "docs/b.md");
    let said = world.refusal(B, SWEEP);
    has(
        &said,
        &["known to have changed: docs/a.md", "`git add -- docs/b.md`"],
    );
    assert!(!said.contains("Left out"), "{said}");
}

#[test]
fn an_app_that_judges_no_call_beforehand_is_told_what_it_took_of_the_other_session() {
    let world = World::with_both_begun();
    world.does(A, "echo as >> docs/a.md");
    world.sh("echo bs >> docs/b.md");
    world.finishes(B, "unheard");
    let call = json!({"tool_name": "Bash", "tool_use_id": "s", "tool_input": {"command": SWEEP}, "tool_response": {}});
    let told = |world: &World| {
        let said = world.hook(B, "PostToolUse", &call).unwrap();
        said["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    world.sh("git add -A");
    has(
        &told(&world),
        &["may have staged", "docs/a.md", "git restore --staged"],
    );
    world.sh("git commit -qm x");
    has(
        &told(&world),
        &[
            "The last commit holds",
            "docs/a.md",
            "git reset --soft HEAD~1",
        ],
    );
}

#[test]
fn a_repository_without_a_commit_can_be_shared_too() {
    let world = World::new();
    world.sh("rm -rf .git; git init -q -b main");
    world.starts(A);
    world.starts(B);
    world.does(A, "echo as > new-a");
    world.does(A, "echo more >> new-a; echo as > both");
    world.does(B, "echo bs > new-b; echo bs >> both");
    let said = world.refusal(B, "git add new-a new-b both");
    has(
        &said,
        &["known to have changed: new-a", "both changed it: both"],
    );
    assert!(Path::new(&world.repo().join("new-a")).exists());
}
