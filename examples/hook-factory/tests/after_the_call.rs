#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const SESSION: &str = "0193b3c4-after";
const TOKEN: &str = concat!("gh", "p_Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5");
const OF_A_CALL_STILL_TO_COME: [&str; 5] =
    ["would", "refuse", "will run", "kept restore", "copied"];

struct World {
    dir: tempfile::TempDir,
    guard: &'static str,
}

impl World {
    fn guarded_by(guard: &'static str) -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            guard,
        };
        std::fs::create_dir(world.at("mine")).unwrap();
        world.git("mine", &["init", "-q", "-b", "main"]);
        for name in ["a", "b", "Cargo.lock"] {
            world.write("mine", name, "first\n");
        }
        world.git("mine", &["add", "."]);
        world.git("mine", &["commit", "-q", "-m", "first"]);
        world
    }

    fn with_another_tree(self) -> World {
        self.git(
            "mine",
            &["worktree", "add", "-q", "-b", "fix/b", "../theirs"],
        );
        self
    }

    fn at(&self, tree: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(tree)
    }

    fn write(&self, tree: &str, name: &str, text: &str) {
        std::fs::write(self.at(tree).join(name), text).unwrap();
    }

    fn sh(&self, tree: &str, command: &str) -> Output {
        command_in_world("sh", self.dir.path())
            .current_dir(self.at(tree))
            .args(["-c", command])
            .env("HOME", self.dir.path())
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_COUNT", "2")
            .env("GIT_CONFIG_KEY_0", "user.name")
            .env("GIT_CONFIG_VALUE_0", "a")
            .env("GIT_CONFIG_KEY_1", "user.email")
            .env("GIT_CONFIG_VALUE_1", "a@example.com")
            .output()
            .unwrap()
    }

    fn git(&self, tree: &str, args: &[&str]) -> String {
        let words: Vec<String> = ["git"]
            .iter()
            .chain(args)
            .map(|word| (*word).to_owned())
            .collect();
        let output = self.sh(tree, &wf::shell_join(&words));
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn stashes(&self, tree: &str) {
        self.write(tree, "a", &format!("changed in {tree}\n"));
        self.git(tree, &["stash", "push", "-q"]);
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("mine"))
            .env("HOME", self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOOK_HANDLERS", "looks-first")
            .env("HOOK_PACKS", format!("ready={}", self.guard))
            .env("HOOK_LIMIT_MS", "60000")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for unset in [
            "CLAUDE_PID",
            "HOOK_GUARDS",
            "HOOK_READY_GUARDS",
            "HOOK_START_LINES",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
        ] {
            command.env_remove(unset);
        }
        command
    }

    fn hears(&self, event: &str, fields: &Value) -> Value {
        let mut input = json!({"session_id": SESSION, "cwd": self.at("mine")});
        input["hook_event_name"] = json!(event);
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
        assert!(output.stderr.is_empty(), "{output:?}");
        let log = self
            .command(&["log", "--json", "--limit", "10000"])
            .output()
            .unwrap();
        let log = String::from_utf8(log.stdout).unwrap();
        assert!(!log.contains("guard.broke"), "{log}");
        serde_json::from_slice(&output.stdout).unwrap_or_default()
    }

    fn starts(&self) {
        self.hears("SessionStart", &json!({"source": "startup"}));
    }

    fn told(&self, call: &Value) -> Option<String> {
        let answer = self.hears("PostToolUse", call);
        assert_eq!(answer.get("decision"), None, "{answer}");
        let said = answer
            .pointer("/hookSpecificOutput/additionalContext")?
            .as_str()
            .unwrap()
            .to_owned();
        assert!(said.starts_with("This ran: "), "{said}");
        assert!(said.contains("\nTo undo it: "), "{said}");
        for wrong in OF_A_CALL_STILL_TO_COME {
            assert!(!said.contains(wrong), "{wrong:?} is in {said}");
        }
        Some(said)
    }

    fn runs(&self, command: &str) -> Option<String> {
        let output = self.sh("mine", command);
        assert!(output.status.success(), "{command}: {output:?}");
        self.told(&json!({
            "tool_name": "Bash",
            "tool_input": {"command": command},
            "tool_response": {
                "stdout": String::from_utf8(output.stdout).unwrap(),
                "stderr": String::from_utf8(output.stderr).unwrap(),
            },
        }))
    }

    fn copies(&self) -> String {
        self.git("mine", &["for-each-ref", "refs"])
    }
}

fn has(said: Option<&String>, words: &[&str]) {
    let said = said.unwrap();
    for word in words {
        assert!(said.contains(word), "{word:?} is not in {said}");
    }
}

#[test]
fn removing_scratch_outside_the_checkout_is_quiet_even_with_a_missing_work_tree() {
    let world = World::guarded_by("removal").with_another_tree();
    std::fs::remove_dir_all(world.at("theirs")).unwrap();
    let scratch = world.at("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let command = wf::shell_join(&[
        String::from("rm"),
        String::from("-rf"),
        scratch.display().to_string(),
    ]);
    assert_eq!(
        world.runs(&command),
        None,
        "only warn for a missing work tree if the command targeted it"
    );
    assert!(!scratch.exists());
}

#[test]
fn scratch_cleanup_still_warns_for_work_inside_a_temporary_checkout_or_its_parent() {
    let world = World::guarded_by("removal");
    world.git(
        "mine",
        &["worktree", "add", "-q", "--detach", "../trees/a tree"],
    );
    std::fs::create_dir(world.at("trees/a tree/notes")).unwrap();
    world.write("trees/a tree/notes", "only-here", "work\n");
    let said = world.runs("rm -rf '../trees/a tree/notes'");
    has(said.as_ref(), &["may have removed", "Tell the person"]);

    std::fs::create_dir(world.at("scratch")).unwrap();
    let said = world.runs("rm -rf ../scratch ../trees");
    assert!(!world.at("trees").exists());
    has(said.as_ref(), &["may have removed", "Tell the person"]);
}

#[test]
fn a_temporary_location_does_not_hide_removal_of_home_the_checkout_or_its_git_folder() {
    let world = World::guarded_by("removal");
    for command in ["rm -rf ~/*", "rm -rf .", "rm -rf ../scratch .git"] {
        let said = world.told(&json!({
            "tool_name": "Bash",
            "tool_input": {"command": command},
            "tool_response": {"stdout": "", "stderr": ""},
        }));
        has(said.as_ref(), &["may have removed", "Tell the person"]);
    }
}

#[test]
fn a_removed_checkout_with_work_found_nowhere_else_is_told_of() {
    let world = World::guarded_by("removal").with_another_tree();
    world.write("theirs", "only-here", "work\n");
    let said = world.runs("rm -rf ../theirs");
    assert!(!world.at("theirs").exists());
    has(said.as_ref(), &["may have removed", "Tell the person"]);
    std::fs::create_dir(world.at("mine").join("target")).unwrap();
    assert_eq!(world.runs("rm -rf target"), None);
}

#[test]
fn a_pop_of_another_trees_entry_is_told_with_the_way_to_put_it_back() {
    let world = World::guarded_by("shared-stash").with_another_tree();
    world.stashes("theirs");
    let id = world.git("mine", &["rev-parse", "stash@{0}"]);
    let id = id.trim();
    let said = world.runs("git stash pop");
    let theirs = world.at("theirs").display().to_string();
    has(said.as_ref(), &[&theirs, id, "git stash store"]);
    let said = said.unwrap();
    let store = said
        .split("To undo it: `")
        .nth(1)
        .unwrap()
        .split('`')
        .next()
        .unwrap();
    assert!(world.sh("mine", store).status.success(), "{store}");
    assert_eq!(
        world.git("mine", &["rev-parse", "stash@{0}"]).trim(),
        id,
        "the undo it names works"
    );
}

#[test]
fn a_pop_of_the_sessions_own_entry_above_another_trees_is_not_told_of() {
    let world = World::guarded_by("shared-stash").with_another_tree();
    world.stashes("theirs");
    let theirs = world.git("mine", &["rev-parse", "stash@{0}"]);
    world.stashes("mine");
    assert_eq!(world.runs("git stash pop"), None);
    assert_eq!(world.git("mine", &["rev-parse", "stash@{0}"]), theirs);
}

#[test]
fn a_quiet_pop_and_a_clear_are_told_as_what_they_may_have_done() {
    let world = World::guarded_by("shared-stash").with_another_tree();
    world.stashes("theirs");
    let quiet = world.runs("git stash pop -q");
    has(quiet.as_ref(), &["may have taken a stash entry"]);
    world.git("mine", &["checkout", "-q", "--", "."]);
    world.stashes("theirs");
    let cleared = world.runs("git stash clear");
    has(cleared.as_ref(), &["may have dropped entries", "git fsck"]);
}

#[test]
fn a_discarded_change_is_told_of_and_nothing_is_copied_or_said_to_be() {
    for command in ["git checkout -- a", "git checkout a", "git reset --hard -q"] {
        let world = World::guarded_by("uncommitted");
        world.write("mine", "a", "changed\n");
        world.write("mine", "new", "still here\n");
        let refs = world.copies();
        let said = world.runs(command);
        assert_eq!(
            std::fs::read_to_string(world.at("mine").join("a")).unwrap(),
            "first\n"
        );
        has(
            said.as_ref(),
            &[
                "may have discarded",
                "made no copy",
                "git fsck --lost-found",
            ],
        );
        assert_eq!(world.copies(), refs, "{command}");
    }
}

#[test]
fn a_switch_of_branch_and_a_dry_run_are_not_told_as_discarding() {
    let world = World::guarded_by("uncommitted");
    world.git("mine", &["branch", "topic"]);
    assert_eq!(world.runs("git checkout -q topic"), None);
    assert_eq!(world.runs("git clean -nd"), None);
}

#[test]
fn a_deleted_branch_is_told_of_unless_another_ref_holds_its_commits() {
    let world = World::guarded_by("uncommitted");
    let makes_topic = || {
        world.git("mine", &["switch", "-q", "-c", "topic"]);
        world.git("mine", &["commit", "-q", "--allow-empty", "-m", "second"]);
        world.git("mine", &["switch", "-q", "main"]);
    };
    makes_topic();
    world.git("mine", &["branch", "held", "topic"]);
    assert_eq!(world.runs("git branch -D topic"), None);
    let said = world.runs("git branch -D held");
    has(
        said.as_ref(),
        &[
            "may have deleted the only copy of some commits",
            "kept none",
            "git fsck --unreachable --no-reflogs",
        ],
    );
    let refs = world.copies();
    let [only] = refs.lines().collect::<Vec<_>>()[..] else {
        panic!("more than one ref is left: {refs}");
    };
    assert!(only.ends_with("refs/heads/main"), "{only}");
    makes_topic();
    let quiet = world.runs("git branch -q -D topic");
    has(quiet.as_ref(), &["may have deleted"]);
    world.git("mine", &["branch", "merged"]);
    assert_eq!(world.runs("git branch -q -d merged"), None);
}

#[test]
fn a_work_tree_removed_by_force_is_told_of_with_its_files() {
    let world = World::guarded_by("uncommitted").with_another_tree();
    world.write("theirs", "a", "changed\n");
    let said = world.runs("git worktree remove --force ../theirs");
    assert!(!world.at("theirs").exists());
    has(
        said.as_ref(),
        &["may have deleted", "Uncommitted files", "Tell the person"],
    );
}

#[test]
fn earlier_edits_that_a_call_staged_or_committed_are_named() {
    let guards = "earlier-edits-untouched+earlier-edits-mixed";
    for (command, words) in [
        (
            "git add -A",
            [
                "may have staged",
                "never touched: a.",
                "git restore --staged -- a",
            ],
        ),
        (
            "git add -A && git commit -q -m all",
            [
                "The last commit holds",
                "changes: a.",
                "git reset --soft HEAD~1",
            ],
        ),
    ] {
        let world = World::guarded_by(guards);
        world.write("mine", "a", "theirs\n");
        world.starts();
        world.write("mine", "b", "mine\n");
        assert_eq!(world.runs("git add b"), None);
        let said = world.runs(command);
        has(said.as_ref(), &words);
    }
}

#[test]
fn an_add_is_told_only_of_the_files_its_own_paths_cover() {
    let world = World::guarded_by("earlier-edits-untouched+earlier-edits-mixed");
    for name in ["a", "Cargo.lock"] {
        world.write("mine", name, "theirs\n");
        world.git("mine", &["add", name]);
    }
    world.starts();
    world.write("mine", "Cargo.lock", "theirs and mine\n");
    world.git("mine", &["add", "Cargo.lock"]);
    world.write("mine", "b", "mine\n");
    for command in ["git add b", "git add -n -A", "git add -N ."] {
        assert_eq!(world.runs(command), None, "{command}");
    }
    let said = world.runs("git add -A");
    has(
        said.as_ref(),
        &[
            "never touched: a.",
            "the session's own: Cargo.lock.",
            "wf cannot tell whether they were staged before this call",
        ],
    );
}

#[test]
fn a_dry_run_of_a_commit_is_not_told_of_the_commit_before_it() {
    let world = World::guarded_by("earlier-edits-untouched");
    world.write("mine", "a", "theirs\n");
    world.starts();
    world.git("mine", &["commit", "-q", "-m", "theirs", "a"]);
    world.write("mine", "b", "mine\n");
    assert_eq!(world.runs("git add b && git commit --dry-run"), None);
}

#[test]
fn a_stash_is_told_only_of_earlier_changes_it_put_away() {
    let world = World::guarded_by("shared-stash").with_another_tree();
    world.write("mine", "a", "theirs\n");
    world.write("mine", "new", "theirs\n");
    world.starts();
    assert_eq!(world.runs("git stash push -- b"), None);
    for command in ["git stash push -- b", "git stash push -q -- b"] {
        world.write("mine", "b", "mine\n");
        assert_eq!(world.runs(command), None, "{command}");
    }
    assert_eq!(world.runs("git stash && git stash pop"), None);
    let said = world.runs("git stash");
    has(
        said.as_ref(),
        &["put away", "began: a.", "git stash pop 'stash@{0}'"],
    );
    assert_eq!(
        world.runs("git stash"),
        None,
        "nothing was left to put away"
    );
    let untracked = world.runs("git stash push -u -m 'with \"new\"'");
    has(untracked.as_ref(), &["put away", "began: new."]);
    world.git("mine", &["stash", "pop", "stash@{1}"]);
    let quiet = world.runs("git stash -q");
    has(quiet.as_ref(), &["may have put away", "began: a."]);
    world.git("mine", &["stash", "pop"]);
    assert_eq!(
        std::fs::read_to_string(world.at("mine").join("a")).unwrap(),
        "theirs\n"
    );
}

#[test]
fn an_earlier_new_file_is_told_of_when_its_folder_went_into_the_stash_with_it() {
    let world = World::guarded_by("shared-stash");
    std::fs::create_dir(world.at("mine").join("notes")).unwrap();
    world.write("mine", "notes/new", "theirs\n");
    world.starts();
    let said = world.runs("git stash -u");
    assert!(!world.at("mine").join("notes").exists());
    has(said.as_ref(), &["put away", "began: notes/new."]);
}

#[test]
fn a_stash_that_leaves_an_earlier_change_in_place_is_not_told_of() {
    let world = World::guarded_by("shared-stash");
    world.write("mine", "a", "theirs\n");
    world.git("mine", &["add", "a"]);
    world.starts();
    world.write("mine", "b", "mine\n");
    assert_eq!(world.runs("git stash push --keep-index"), None);
}

#[test]
fn a_checkout_of_files_is_told_wherever_git_acts_and_however_they_are_named() {
    let world = World::guarded_by("uncommitted").with_another_tree();
    world.write("theirs", "only-there", "first\n");
    world.git("theirs", &["add", "only-there"]);
    world.git("theirs", &["commit", "-q", "-m", "second"]);
    for command in [
        "git -C ../theirs checkout only-there",
        "git -C ../theirs checkout '*-there'",
        "git -C ../theirs checkout :/only-there",
        "git checkout '*.lock'",
    ] {
        world.write("theirs", "only-there", "changed\n");
        world.write("mine", "Cargo.lock", "changed\n");
        let said = world.runs(command);
        has(said.as_ref(), &["may have discarded"]);
    }
    world.git("theirs", &["checkout", "-q", "--", "."]);
    world.git("mine", &["branch", "topic"]);
    world.write("mine", "topic", "a file named as the branch is\n");
    assert_eq!(world.runs("git -C ../theirs checkout -q topic"), None);
}

#[test]
fn a_commit_on_a_branch_someone_else_switched_to_is_told_of_and_ones_own_switch_is_not() {
    let world = World::guarded_by("switched-checkout");
    world.git("mine", &["branch", "topic"]);
    assert_eq!(world.runs("git status"), None);
    world.git("mine", &["switch", "-q", "topic"]);
    let said = world.runs("git commit -q --allow-empty -m x");
    has(
        said.as_ref(),
        &["acted on the branch topic", "git switch main"],
    );
    let own = "git commit -q --allow-empty -m y && git switch -q main";
    assert_eq!(world.runs(own), None);
    assert_eq!(world.runs("git commit -q --allow-empty -m z"), None);
}

#[test]
fn a_lock_file_edited_by_hand_is_told_of_with_the_command_that_writes_it() {
    let world = World::guarded_by("generated-files");
    let file = world.at("mine").join("Cargo.lock");
    let edit = |file: &Path| {
        json!({
            "tool_name": "Edit",
            "tool_input": {"file_path": file},
            "tool_response": {"filePath": file},
        })
    };
    let said = world.told(&edit(&file));
    has(said.as_ref(), &["lock file", "git restore --"]);
    assert_eq!(world.told(&edit(&world.at("mine").join("a"))), None);
}

#[test]
fn a_skipped_hook_is_told_as_skipped() {
    let world = World::guarded_by("no-verify");
    let said = world.runs("git commit -q --allow-empty --no-verify -m x");
    has(said.as_ref(), &["--no-verify skipped", "Run the hooks now"]);
}

fn with_a_remote() -> World {
    let world = World::guarded_by("sent-secret");
    std::fs::create_dir(world.at("remote")).unwrap();
    world.git("remote", &["init", "-q", "--bare", "-b", "main"]);
    world.git("mine", &["remote", "add", "origin", "../remote"]);
    world.git("mine", &["push", "-q", "-u", "origin", "main"]);
    world.git("mine", &["remote", "set-head", "origin", "main"]);
    world
}

fn names_the_token_and_shows_nothing_of_it(said: Option<&String>, words: &[&str]) {
    has(said, words);
    for start in 0..=TOKEN.len() - 8 {
        assert!(!said.unwrap().contains(&TOKEN[start..start + 8]));
    }
}

#[test]
fn a_secret_in_a_commit_that_was_made_is_told_with_its_place_until_a_clean_one_follows() {
    let world = with_a_remote();
    world.write("mine", "a", &format!("first\n{TOKEN}\n"));
    assert_eq!(world.runs("git commit -a --dry-run"), None);
    let said = world.runs("git commit -qam x");
    let commit = world.git("mine", &["rev-parse", "--short=10", "HEAD"]);
    let place = format!("in a in commit {}, line 2", commit.trim());
    names_the_token_and_shows_nothing_of_it(
        said.as_ref(),
        &["newest commits here", &place, "Before anything is pushed"],
    );
    assert!(!said.unwrap().contains("sent out"));
    world.write("mine", "a", "first\n");
    assert_eq!(
        world.runs("git commit -qa --amend --allow-empty -m x"),
        None
    );
}

#[test]
fn a_secret_that_a_push_sent_is_told_even_if_a_later_commit_removed_it() {
    for (branch, push) in [
        ("main", "git push -q"),
        ("topic", "git push -q -u origin topic"),
        ("topic", "git push -q --all origin"),
        ("topic", "git push -q ../remote topic"),
    ] {
        let world = with_a_remote();
        world.git("mine", &["switch", "-q", "-C", branch]);
        if branch == "main" {
            world.git("mine", &["branch", "-q", "-u", "origin/main"]);
        }
        world.write("mine", "a", &format!("{TOKEN}\n"));
        world.git("mine", &["commit", "-qam", "adds"]);
        let commit = world.git("mine", &["rev-parse", "--short=10", "HEAD"]);
        world.write("mine", "a", "first\n");
        world.git("mine", &["commit", "-qam", "removes"]);
        let said = world.runs(push);
        let place = format!("in a in commit {}, line 1", commit.trim());
        names_the_token_and_shows_nothing_of_it(
            said.as_ref(),
            &["may have sent out", &place, "has to be replaced"],
        );
        if push == "git push -q" {
            world.write("mine", "b", "clean\n");
            assert_eq!(world.runs("git commit -qam clean && git push -q"), None);
        }
    }
}

#[test]
fn a_commit_and_its_push_in_one_call_are_told_once_as_sent() {
    let world = with_a_remote();
    world.write("mine", "a", &format!("{TOKEN}\n"));
    let said = world.runs("git commit -qam x && git push -q");
    names_the_token_and_shows_nothing_of_it(said.as_ref(), &["may have sent out"]);
    assert_eq!(said.unwrap().matches("in commit").count(), 1);
}

#[test]
fn a_text_that_went_to_github_is_told_of_only_if_it_holds_a_secret() {
    let world = with_a_remote();
    let posts = |command: &str| {
        world.told(&json!({
            "tool_name": "Bash",
            "tool_input": {"command": command},
            "tool_response": {"stdout": "", "stderr": ""},
        }))
    };
    let command = "gh issue create --title a --body-file notes.md";
    world.write("mine", "notes.md", "nothing\n");
    assert_eq!(posts(command), None);
    world.write("mine", "notes.md", &format!("one\n{TOKEN}\n"));
    let said = posts(command);
    names_the_token_and_shows_nothing_of_it(
        said.as_ref(),
        &["may have sent out", "in notes.md, line 2"],
    );
}
