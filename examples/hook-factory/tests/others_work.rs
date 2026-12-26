#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

use support::HOLDS_THE_DIGEST_OF_THE_FACTORY;

const OWN: &str = "session-own";
const OTHER: &str = "session-other";
const THIRD: &str = "session-third";

struct World {
    dir: tempfile::TempDir,
}

fn in_shell(folder: &Path, script: &str) -> String {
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
    String::from_utf8(ran.stdout).unwrap()
}

#[derive(Debug, PartialEq, Eq)]
enum Said {
    Nothing,
    Refusal(String),
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        in_shell(
            &world.repo(),
            "git init -q -b main; mkdir sub; for f in own theirs third sub/deep; do echo first > $f; done; git add .; git commit -qm first; git branch other",
        );
        world.starts(OWN);
        world.starts(OTHER);
        world
    }

    fn with_a_file_of_each() -> World {
        let world = World::new();
        world.runs(OTHER, "echo more >> theirs");
        world.runs(OWN, "echo more >> own");
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("repo")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.dir.path())
            .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_THE_FACTORY)
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_TOGETHER", "1")
            .env("HOOK_PACKS", "ready=others-work")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
            .env_remove("HOOK_HANDLERS")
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

    fn hook(&self, (session, folder): (&str, &Path), event: &str, fields: &Value) -> Vec<u8> {
        let mut input = json!({"session_id": session, "cwd": folder, "hook_event_name": event});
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
        output.stdout
    }

    fn starts(&self, session: &str) {
        self.hook(
            (session, &self.repo()),
            "SessionStart",
            &json!({"source": "startup"}),
        );
    }

    fn ends(&self, session: &str) {
        self.hook(
            (session, &self.repo()),
            "SessionEnd",
            &json!({"reason": "other"}),
        );
    }

    fn begins(&self, session: &str, folder: &Path, id: &str) {
        let call = json!({"tool_name": "Bash", "tool_use_id": id, "tool_input": {"command": "make it so"}});
        self.hook((session, folder), "PreToolUse", &call);
    }

    fn finishes(&self, session: &str, folder: &Path, id: &str) {
        let call = json!({"tool_name": "Bash", "tool_use_id": id, "tool_input": {"command": "make it so"}, "tool_response": {}});
        self.hook((session, folder), "PostToolUse", &call);
    }

    fn runs_in(&self, session: &str, folder: &Path, script: &str) {
        self.begins(session, folder, "only");
        in_shell(folder, script);
        self.finishes(session, folder, "only");
    }

    fn runs(&self, session: &str, script: &str) {
        self.runs_in(session, &self.repo(), script);
    }

    fn before_in(&self, folder: &Path, command: &str) -> Said {
        let call = json!({"tool_name": "Bash", "tool_use_id": "asked", "tool_input": {"command": command}});
        let said = self.hook((OWN, folder), "PreToolUse", &call);
        self.no_guard_broke(command);
        if said.is_empty() {
            self.finishes(OWN, folder, "asked");
            return Said::Nothing;
        }
        let said: Value = serde_json::from_slice(&said).unwrap();
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{command}: {said}");
        let why = said["permissionDecisionReason"].as_str().unwrap();
        Said::Refusal(why.to_owned())
    }

    fn no_guard_broke(&self, command: &str) {
        let broke: i64 = rusqlite::Connection::open(self.at("state/log.db"))
            .unwrap()
            .query_row(
                "SELECT count(*) FROM event WHERE name IN ('guard.broke', 'hook.failed', 'hook.panicked', 'hook.over_time')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(broke, 0, "{command}");
    }

    fn refusal(&self, command: &str) -> String {
        match self.before_in(&self.repo(), command) {
            Said::Refusal(why) => why,
            Said::Nothing => panic!("{command} passed"),
        }
    }

    fn passes(&self, command: &str) {
        assert_eq!(
            self.before_in(&self.repo(), command),
            Said::Nothing,
            "{command}"
        );
    }
}

fn offered(why: &str) -> &str {
    let line = why.rsplit_once(": `").unwrap().1;
    line.split_once('`').unwrap().0
}

#[test]
fn what_takes_anothers_file_is_refused_and_the_same_for_its_own_passes() {
    let world = World::new();
    in_shell(&world.repo(), "git commit -q --allow-empty -m second");
    world.runs(OTHER, "echo more >> theirs");
    world.runs(OWN, "echo more >> own");
    world.runs(OTHER, "echo new > theirs-new");
    world.runs(OWN, "echo new > own-new");
    for (command, narrower) in [
        ("git stash", "git stash push -- own"),
        ("git stash -u", "git stash push -u -- own own-new"),
        (
            "git stash push -m 'my work'",
            "git stash push -m 'my work' -- own",
        ),
        ("git restore .", "git restore -- own"),
        (
            "git stash push -um 'my work'",
            "git stash push -um 'my work' -- own own-new",
        ),
        ("git stash -qmwork", "git stash push -qmwork -- own"),
        (
            "git stash save my work",
            "git stash push -m 'my work' -- own",
        ),
        (
            "git restore -SWs HEAD~1 .",
            "git restore -SWs 'HEAD~1' -- own",
        ),
        ("git checkout .", "git checkout -- own"),
        ("git checkout -- .", "git checkout -- own"),
        ("git checkout HEAD .", "git checkout HEAD -- own"),
        ("git checkout other .", "git checkout other -- own"),
        ("git checkout other -- .", "git checkout other -- own"),
        ("git checkout own theirs", "git checkout -- own"),
        ("git checkout -qf .", "git checkout -qf -- own"),
        ("git reset --hard", "git restore --staged --worktree -- own"),
        (
            "git reset --hard HEAD~1",
            "git restore '--source=HEAD~1' --staged --worktree -- own",
        ),
        ("git clean -fd", "git clean -fd -- own-new"),
        ("git clean -fde keep", "git clean -fde keep -- own-new"),
    ] {
        let why = world.refusal(command);
        assert!(why.contains("theirs"), "{command}: {why}");
        assert!(why.contains(OTHER), "{command}: {why}");
        assert_eq!(offered(&why), narrower, "{command}: {why}");
    }
    world.refusal("git stash");
    for narrower in [
        "git stash push -u -- own own-new",
        "git clean -fd -- own-new",
    ] {
        world.passes(narrower);
    }
    let why = world.refusal("git restore theirs");
    assert!(why.contains("Nothing else it takes"), "{why}");
    let Said::Refusal(why) = world.before_in(&world.repo().join("sub"), "git stash") else {
        panic!("it passed");
    };
    in_shell(&world.repo().join("sub"), offered(&why));
    let left = in_shell(&world.repo(), "git diff --name-only");
    assert_eq!(left, "theirs\n");
}

#[test]
fn a_switch_is_refused_while_another_session_has_only_committed_work_here() {
    let world = World::new();
    world.passes("git switch other");
    world.runs(OTHER, "echo more >> theirs; git commit -qam theirs");
    assert_eq!(in_shell(&world.repo(), "git status --porcelain"), "");
    for (command, beside) in [
        ("git switch other", "../repo-other other"),
        ("git switch -c new", "-b new ../repo-new"),
        ("git checkout -b newer", "-b newer ../repo-newer"),
        ("git checkout -qb joined", "-b joined ../repo-joined"),
        ("git checkout -bword", "-b word ../repo-word"),
        ("git switch -cshort main", "-b short ../repo-short main"),
        ("git switch -qC moved", "-B moved ../repo-moved"),
        ("git switch --detach", "--detach ../repo-HEAD HEAD"),
        ("git branch late && git switch late", "../repo-late late"),
        ("git checkout \"$SOMEWHERE\"", "../repo-BRANCH BRANCH"),
    ] {
        let why = world.refusal(command);
        let above = format!("{}/", world.at("").display());
        assert_eq!(
            offered(&why).replace(&above.replace("//", "/"), "../"),
            format!("git worktree add {beside}"),
            "{command}: {why}"
        );
        assert!(
            why.contains("(claude-code) changed theirs and made 1 commit"),
            "{why}"
        );
        if !command.contains("late") && !command.contains('$') {
            in_shell(&world.repo(), offered(&why));
        }
    }
    for command in ["git checkout main", "git reset --hard"] {
        world.passes(command);
    }
}

#[test]
fn a_session_that_only_committed_what_was_changed_before_it_is_at_work_here_too() {
    let world = World::new();
    in_shell(&world.repo(), "echo earlier >> third");
    world.starts(THIRD);
    world.runs(THIRD, "git commit -qam earlier");
    let why = world.refusal("git switch other");
    assert!(
        why.contains(&format!("{THIRD} (claude-code) made 1 commit")),
        "{why}"
    );
}

#[test]
fn nothing_is_refused_once_the_other_session_ended() {
    let world = World::with_a_file_of_each();
    world.refusal("git stash");
    world.refusal("git switch other");
    world.ends(OTHER);
    for command in ["git stash", "git switch -c new"] {
        world.passes(command);
    }
}

#[test]
fn nothing_is_refused_for_a_session_that_works_in_another_work_tree() {
    let world = World::new();
    in_shell(&world.repo(), "git worktree add -q -b linked ../linked");
    world.runs_in(
        OTHER,
        &world.at("linked"),
        "echo more >> theirs; git commit -qam theirs; echo more >> theirs",
    );
    world.runs(OWN, "echo more >> own");
    for command in ["git stash", "git switch other"] {
        world.passes(command);
    }
    let why = world.refusal("git -C ../linked stash");
    assert!(why.contains(OTHER), "{why}");
}

#[test]
fn a_change_no_open_session_made_is_left_to_the_kept_copy() {
    let world = World::new();
    in_shell(&world.repo(), "echo by-hand >> third");
    world.runs(OWN, "echo more >> own");
    world.passes("git stash");
    world.passes("git restore third");
}

#[test]
fn what_another_session_committed_is_no_longer_its_to_lose() {
    let world = World::new();
    world.runs(OTHER, "echo more >> theirs; git commit -qam theirs");
    world.runs(OWN, "echo mine >> theirs");
    world.passes("git stash");
    world.runs(OTHER, "echo again >> theirs");
    let why = world.refusal("git stash");
    assert!(why.contains("theirs of session"), "{why}");
    world.runs(
        OWN,
        "echo mine >> theirs; export GIT_COMMITTER_DATE=\"@$(($(date +%s) + 5)) +0000\"; git commit -qam both; echo mine >> theirs",
    );
    world.passes("git stash");
}

#[test]
fn a_file_both_changed_is_still_the_others_too() {
    let world = World::new();
    world.runs(OTHER, "echo more >> theirs");
    world.runs(OWN, "echo mine >> theirs; echo mine >> own");
    let why = world.refusal("git stash");
    assert_eq!(offered(&why), "git stash push -- own", "{why}");
}

#[test]
fn what_another_sessions_running_command_wrote_is_seen_before_it_ends() {
    let world = World::new();
    world.begins(OTHER, &world.repo(), "long");
    in_shell(&world.repo(), "echo more >> theirs");
    let why = world.refusal("git stash");
    assert!(why.contains(OTHER), "{why}");
}

#[test]
fn a_refused_call_is_not_taken_for_one_that_may_have_changed_what_another_changes_next() {
    let world = World::with_a_file_of_each();
    world.refusal("git stash");
    world.runs(
        OTHER,
        "echo more >> third; git commit -qam all; echo more >> third",
    );
    for _ in 0..2 {
        let why = world.refusal("git restore .");
        assert!(why.contains("third of session"), "{why}");
    }
}

#[test]
fn work_that_may_be_either_sessions_is_refused_only_once() {
    let world = World::new();
    world.begins(OTHER, &world.repo(), "long");
    world.runs(OWN, "echo more >> own");
    let why = world.refusal("git stash");
    assert!(why.contains("may be of"), "{why}");
    world.passes("git stash");
    world.refusal("git switch other");
    world.passes("git switch other");
    world.finishes(OTHER, &world.repo(), "long");
    world.runs(OTHER, "echo more >> theirs");
    world.refusal("git stash");
    world.refusal("git stash");
}

#[test]
fn a_call_only_the_shell_can_fill_in_is_judged_by_all_it_may_take() {
    let world = World::with_a_file_of_each();
    let from_a_revision = "git restore --source=REVISION --staged --worktree -- own";
    for command in [
        "git reset --hard \"$BASE\"",
        "BASE=$(git merge-base main HEAD); git reset --hard $BASE",
        "git reset --hard $(git merge-base main HEAD)",
    ] {
        for _ in 0..2 {
            let why = world.refusal(command);
            assert!(why.contains(OTHER), "{command}: {why}");
            assert_eq!(offered(&why), from_a_revision, "{command}: {why}");
        }
    }
    world.passes("git reset \"$BASE\"");
    let why = world.refusal("git checkout \"$BASE\" -- \"$FILE\"");
    assert!(why.contains("may discard"), "{why}");
    assert_eq!(offered(&why), "git checkout REVISION -- own", "{why}");
    world.passes("git checkout \"$BASE\" -- \"$FILE\"");
}

#[test]
fn an_untracked_file_that_a_clean_or_stash_only_the_shell_knows_may_take_is_refused_once() {
    for command in ["git clean -fd \"$DIR\"", "git stash push -u -- \"$DIR\""] {
        let world = World::new();
        world.runs(OTHER, "echo new > theirs-new");
        let why = world.refusal(command);
        assert!(why.contains("theirs-new"), "{command}: {why}");
        world.passes(command);
    }
}

#[test]
fn a_staged_stash_takes_tracked_changes_added_earlier_in_the_call() {
    let world = World::with_a_file_of_each();
    for command in [
        "git add -A && git stash push --staged",
        "git add -A && git stash -S",
        "git add -u && git stash push -S -- theirs",
    ] {
        let why = world.refusal(command);
        assert!(why.contains("would stash away"), "{command}: {why}");
        assert!(
            why.contains(&format!("theirs of session {OTHER}")),
            "{command}: {why}"
        );
    }
    world.passes("git stash push --staged");
    world.passes("git add own && git stash -S");
    world.passes("git add -A && git stash push --staged -- own");
    let why = world.refusal("git add -A && git stash push --staged");
    assert_eq!(
        offered(&why),
        "git add -- own && git stash push --staged -- own"
    );
    in_shell(&world.repo(), offered(&why));
    assert_eq!(
        in_shell(&world.repo(), "git status --porcelain"),
        " M theirs\n"
    );
}

#[test]
fn a_merge_reset_discards_tracked_changes_added_earlier_in_the_call() {
    let world = World::with_a_file_of_each();
    world.passes("git reset --merge");
    world.passes("git add own && git reset --merge");
    world.passes("git add -An && git reset --merge");
    let uncertain = "git add \"$FILE\" && git reset --merge";
    assert!(world.refusal(uncertain).contains("may discard"));
    world.passes(uncertain);
    world.refusal("git stage theirs && git reset --mer");
    let why = world.refusal("git add -A && git reset --merge");
    assert!(why.contains("would discard"), "{why}");
    assert!(why.contains(&format!("theirs of session {OTHER}")), "{why}");
    in_shell(&world.repo(), offered(&why));
    assert_eq!(
        in_shell(&world.repo(), "git status --porcelain"),
        " M theirs\n"
    );
}

#[test]
fn a_new_file_the_same_call_stages_first_is_among_what_it_takes() {
    let world = World::new();
    world.runs(OTHER, "echo new > theirs-new");
    world.runs(OWN, "echo new > own-new; echo more >> own");
    let restores = "git restore --staged --worktree -- own own-new";
    for (command, narrower) in [
        ("git add -A && git stash", "git stash push -- own own-new"),
        ("git add -A && git reset --hard", restores),
        ("git stage . && git reset --hard", restores),
        (
            "cd sub && git add -A && git stash",
            "git stash push -- own own-new",
        ),
    ] {
        for _ in 0..2 {
            let why = world.refusal(command);
            assert!(why.contains("theirs-new"), "{command}: {why}");
            assert_eq!(
                offered(&why),
                format!("git add -- own-new && {narrower}"),
                "{command}: {why}"
            );
        }
    }
    for command in [
        "git add own-new && git stash",
        "git add -A && git stash push -- own own-new",
        "git add -An && git stash",
        "git add -A && git restore .",
    ] {
        world.passes(command);
    }
    world.refusal("git add \"$FILE\" && git stash");
    world.passes("git add \"$FILE\" && git stash");
    in_shell(
        &world.repo(),
        "git add -- own-new && git stash push -q -- own own-new",
    );
    assert_eq!(
        in_shell(&world.repo(), "git status --porcelain"),
        "?? theirs-new\n"
    );
}
