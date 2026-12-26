#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

use support::HOLDS_THE_DIGEST_OF_THE_FACTORY;

const SESSION: &str = "0193b3c4-earlier";
const READY: &str = "ready=earlier-edits-untouched+earlier-edits-mixed";

struct World {
    dir: tempfile::TempDir,
}

#[derive(Debug, PartialEq, Eq)]
enum Said {
    Nothing,
    Refusal(String),
    Warning(String),
}

fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(folder)
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn write(folder: &Path, name: &str, text: &str) {
    let file = folder.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let repo = world.repo();
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        for name in ["a", "b", "c", "src/d", "src/e"] {
            write(&repo, name, "first\n");
        }
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let made = world.command(&["job", "sweep"]).output().unwrap();
        assert!(made.status.success(), "{made:?}");
        world
    }

    fn with_a_before_and_b_since() -> World {
        let world = World::new();
        write(&world.repo(), "a", "theirs\n");
        world.starts();
        write(&world.repo(), "b", "mine\n");
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.dir.path())
            .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_THE_FACTORY)
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOOK_HANDLERS", "looks-first")
            .env("HOOK_PACKS", READY)
            .env("HOOK_LIMIT_MS", "60000")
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

    fn hook(&self, event: &str, fields: &Value) -> Vec<u8> {
        let output = self.hears(event, fields);
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(self.failures(), Vec::<String>::new());
        output.stdout
    }

    fn hears(&self, event: &str, fields: &Value) -> Output {
        let mut input =
            json!({"session_id": SESSION, "cwd": self.repo(), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut child = self.command(&["hook", "claude-code"]).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        output
    }

    fn failures(&self) -> Vec<String> {
        let log = self
            .command(&["log", "--json", "--limit", "10000"])
            .output()
            .unwrap();
        String::from_utf8(log.stdout)
            .unwrap()
            .lines()
            .filter(|line| {
                [
                    "guard.broke",
                    "hook.failed",
                    "hook.panicked",
                    "hook.over_time",
                ]
                .iter()
                .any(|name| line.contains(name))
            })
            .map(str::to_owned)
            .collect()
    }

    fn state_is_moved_by(&self, versions: i64) {
        let state = rusqlite::Connection::open(self.dir.path().join("state/state.db")).unwrap();
        let version: i64 = state
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        state
            .pragma_update(None, "user_version", version + versions)
            .unwrap();
    }

    fn starts(&self) {
        let said = self.hook("SessionStart", &json!({"source": "startup"}));
        assert!(said.is_empty(), "{said:?}");
    }

    fn before(&self, command: &str) -> Said {
        let call = json!({"tool_name": "Bash", "tool_input": {"command": command}});
        let said = self.hook("PreToolUse", &call);
        if said.is_empty() {
            return Said::Nothing;
        }
        let said: Value = serde_json::from_slice(&said).unwrap();
        let said = &said["hookSpecificOutput"];
        let text = |field: &str| said[field].as_str().unwrap().to_owned();
        if said["permissionDecision"] == "deny" {
            Said::Refusal(text("permissionDecisionReason"))
        } else {
            Said::Warning(text("additionalContext"))
        }
    }

    fn refusal(&self, command: &str) -> String {
        match self.before(command) {
            Said::Refusal(text) => text,
            said => panic!("{command}: {said:?}"),
        }
    }

    fn passes(&self, command: &str) {
        assert_eq!(self.before(command), Said::Nothing, "{command}");
    }

    fn runs_the_offer(&self, refusal: &str, starting: &str) {
        let offered = refusal
            .split('`')
            .find(|text| text.starts_with(starting))
            .unwrap_or_else(|| panic!("no {starting} in {refusal}"));
        let ran = command_in_world("sh", self.dir.path())
            .args(["-c", offered])
            .current_dir(self.repo())
            .env("GIT_AUTHOR_NAME", "a")
            .env("GIT_AUTHOR_EMAIL", "a@example.com")
            .env("GIT_COMMITTER_NAME", "a")
            .env("GIT_COMMITTER_EMAIL", "a@example.com")
            .env("GIT_EDITOR", "echo mine >")
            .output()
            .unwrap();
        assert!(ran.status.success(), "{offered}: {ran:?}");
    }

    fn staged(&self) -> String {
        git(&self.repo(), &["diff", "--cached", "--name-only"])
    }
}

#[test]
fn a_sweep_is_refused_names_the_earlier_edit_and_offers_the_sessions_own_files() {
    let world = World::with_a_before_and_b_since();
    for sweep in [
        "git add -A",
        "git add .",
        "git add -u",
        "git stage a b",
        "git commit -am x",
        "git add -A && git commit -m x",
        "cd src && git add -A",
        "git -C src add ..",
    ] {
        let said = world.refusal(sweep);
        assert!(said.contains("never touched: a."), "{sweep}: {said}");
        assert!(said.contains("`git add -- b`"), "{sweep}: {said}");
    }
    assert_eq!(world.staged(), "");
    world.runs_the_offer(&world.refusal("git add -A"), "git add");
    assert_eq!(world.staged(), "b\n");
    world.passes("git commit -m x");
}

#[test]
fn a_guard_that_could_not_open_the_state_refuses_again_at_the_first_call_after_it_can() {
    let world = World::with_a_before_and_b_since();
    let sweep = json!({"tool_name": "Bash", "tool_input": {"command": "git add -A"}});
    let refuses = || {
        let heard = world.hears("PreToolUse", &sweep).stdout;
        String::from_utf8(heard)
            .unwrap()
            .contains("never touched: a.")
    };
    assert!(refuses());
    world.state_is_moved_by(1);
    for _ in 0..6 {
        assert!(!refuses());
    }
    assert!(!world.failures().is_empty());
    world.state_is_moved_by(-1);
    assert!(refuses(), "the guard is still left out");
}

#[test]
fn what_takes_no_earlier_edit_passes() {
    let world = World::with_a_before_and_b_since();
    write(&world.repo(), "src/d", "mine\n");
    for command in [
        "git add src/",
        "git add b",
        "git add b && git commit -m x",
        "git commit -m x -- b",
        "(cd src && git add .)",
        "cd src && git add .",
        "git add --dry-run -A",
        "git add -p",
        "git checkout -- a && git add -A",
        "cd \"$SOMEWHERE\" && git add -A",
    ] {
        world.passes(command);
    }
    let said = world.refusal("(cd src && git add .); git add .");
    assert!(said.contains("`git add -- b src/d`"), "{said}");
}

#[test]
fn a_plain_commit_that_would_take_what_was_staged_before_is_refused_with_one_that_does_not() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "a", "theirs\n");
    git(&repo, &["add", "a"]);
    world.starts();
    write(&repo, "b", "mine\n");
    write(&repo, "new", "mine\n");
    std::fs::remove_file(repo.join("c")).unwrap();
    git(&repo, &["add", "b", "new"]);
    git(&repo, &["rm", "-q", "--cached", "c"]);
    for command in ["git commit -m x", "git add b && git commit -m x"] {
        let said = world.refusal(command);
        assert!(said.contains("never touched: a."), "{said}");
        assert!(said.contains("`git add -- b new`"), "{said}");
        assert!(said.contains("`git commit -- b c new`"), "{said}");
    }
    world.passes("git reset -q && git add b && git commit -m x");
    let said = world.refusal("git commit -m x");
    world.runs_the_offer(&said, "git add");
    world.runs_the_offer(&said, "git commit");
    assert_eq!(world.staged(), "a\n");
    let committed = git(&repo, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(committed, "b\nc\nnew\n");
}

#[test]
fn a_file_that_holds_both_edits_is_warned_about_and_left_out_of_the_offer() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "a", "theirs\n");
    write(&repo, "src/d", "theirs\n");
    world.starts();
    write(&repo, "a", "theirs\nmine\n");
    write(&repo, "b", "mine\n");
    let Said::Warning(said) = world.before("git add a b") else {
        panic!("no warning");
    };
    assert!(said.contains("takes both: a."), "{said}");
    assert!(said.contains("`git diff HEAD -- a`"), "{said}");
    let said = world.refusal("git add -A");
    assert!(said.contains("never touched: src/d."), "{said}");
    assert!(said.contains("`git add -- b`"), "{said}");
    assert!(said.contains("hold earlier changes: a."), "{said}");
}

#[test]
fn in_a_checkout_clean_at_the_start_or_never_recorded_nothing_is_said() {
    let clean = World::new();
    clean.starts();
    let unheard = World::new();
    write(&unheard.repo(), "a", "theirs\n");
    for world in [&clean, &unheard] {
        for number in 0..500 {
            write(&world.repo(), &format!("made/{number}"), "mine\n");
        }
        write(&world.repo(), "b", "mine\n");
        for command in [
            "git add -A",
            "git commit -am x",
            "git add -A && git commit -m x",
        ] {
            world.passes(command);
        }
    }
}

#[test]
fn a_name_git_would_read_as_a_pattern_is_offered_as_it_is() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "i.txt", "theirs\n");
    world.starts();
    write(&repo, "[id].txt", "mine\n");
    write(&repo, "it's mine", "mine\n");
    world.runs_the_offer(&world.refusal("git add -A"), "git ");
    assert_eq!(world.staged(), "[id].txt\nit's mine\n");
}

#[test]
fn a_sweep_of_an_earlier_folder_of_twenty_thousand_files_is_refused_and_names_ten() {
    let world = World::new();
    let repo = world.repo();
    for number in 0..20_000 {
        let name = format!("data/{}/{number}", number % 20);
        write(&repo, &name, "");
    }
    world.starts();
    write(&repo, "b", "mine\n");
    let said = world.refusal("git add -A");
    assert!(said.contains("and 19990 more"), "{said}");
    assert!(said.contains("`git add -- b`"), "{said}");
}

#[test]
fn an_earlier_edit_stashed_and_brought_back_in_the_call_is_still_refused() {
    let world = World::with_a_before_and_b_since();
    for command in [
        "git stash && git pull --rebase && git stash pop && git add -A && git commit -m x",
        "git stash && git stash pop && git commit -am x",
        "git stash && git stash apply && git add -A",
        "git stash && git stash pop stash@{0} && git add -A",
        "git stash && git checkout -- . && git stash pop && git add -A",
    ] {
        let said = world.refusal(command);
        assert!(said.contains("never touched: a."), "{command}: {said}");
    }
    for command in [
        "git stash && git add -A",
        "git stash && git commit -am x",
        "git stash && git stash drop && git stash pop && git add -A",
        "git checkout -- a && git stash && git stash pop && git add -A",
        "git stash && git stash pop && git commit -m x",
    ] {
        world.passes(command);
    }
}

#[test]
fn what_was_staged_before_is_followed_through_a_stash_and_an_unstage_in_the_call() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "a", "theirs\n");
    git(&repo, &["add", "a"]);
    world.starts();
    write(&repo, "b", "mine\n");
    git(&repo, &["add", "b"]);
    for command in [
        "git stash -k && cargo test && git commit -m x",
        "git stash push --keep-index && git commit -m x",
        "git stash && git stash pop --index && git commit -m x",
        "git stash && git stash pop && git add -A && git commit -m x",
        "git stash && git stash pop && git commit -am x",
        "git reset -q && git commit -am x",
        "git restore --staged a && git commit -am x",
        "git reset -q && git commit -m x -- a",
        "git reset -q && git add -A",
    ] {
        let said = world.refusal(command);
        assert!(said.contains("never touched: a."), "{command}: {said}");
    }
    for command in [
        "git stash && git commit -m x",
        "git stash && git stash pop && git commit -m x",
        "git reset -q && git commit -m x -- b",
        "git reset -q && git add b && git commit -m x",
    ] {
        world.passes(command);
    }
}

#[test]
fn a_new_file_staged_before_is_staged_again_by_a_pop_and_left_by_a_commit_of_tracked_files() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "new", "theirs\n");
    git(&repo, &["add", "new"]);
    world.starts();
    write(&repo, "b", "mine\n");
    let said = world.refusal("git stash && git stash pop && git commit -m x");
    assert!(said.contains("never touched: new."), "{said}");
    world.passes("git reset -q && git commit -am x");
}

#[test]
fn with_many_files_of_its_own_a_refused_commit_says_to_name_them_in_the_commit() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "a", "theirs\n");
    git(&repo, &["add", "a"]);
    write(&repo, "src/d", "theirs\n");
    world.starts();
    let own: Vec<String> = (0..41).map(|number| format!("made/{number}")).collect();
    for name in &own {
        write(&repo, name, "mine\n");
    }
    let sweep = world.refusal("git add src/d made");
    assert!(!sweep.contains("git commit --"), "{sweep}");
    git(&repo, &["add", "made"]);
    let said = world.refusal("git commit -m x");
    assert!(said.contains("your own 41 files"), "{said}");
    assert!(said.contains("after `git commit --`"), "{said}");
    assert!(said.contains("without `-a`"), "{said}");
    world.passes(&format!("git commit -m x -- {}", own.join(" ")));
}

#[test]
fn a_mixed_file_git_does_not_track_is_to_be_read_itself() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "a", "theirs\n");
    write(&repo, "notes.md", "theirs\n");
    world.starts();
    write(&repo, "a", "theirs\nmine\n");
    write(&repo, "notes.md", "theirs\nmine\n");
    let Said::Warning(said) = world.before("git add notes.md") else {
        panic!("no warning");
    };
    assert!(said.contains("Read the whole of notes.md"), "{said}");
    assert!(!said.contains("git diff HEAD"), "{said}");
    let Said::Warning(both) = world.before("git add a notes.md") else {
        panic!("no warning");
    };
    assert!(both.contains("`git diff HEAD -- a`"), "{both}");
    assert!(both.contains("`git add -N -- notes.md`"), "{both}");
    world.passes("git add -N -- notes.md");
    world.runs_the_offer(&said, "git add -N");
    let shown = git(&repo, &["diff", "HEAD", "--", "notes.md"]);
    assert!(shown.contains("+mine"), "{shown}");
}

#[test]
fn a_new_file_only_marked_is_refused_once_the_call_also_commits() {
    let world = World::new();
    write(&world.repo(), "new", "theirs\n");
    world.starts();
    world.passes("git add -N new");
    let said = world.refusal("git add -N new && git commit -am x");
    assert!(said.contains("never touched: new."), "{said}");
}
