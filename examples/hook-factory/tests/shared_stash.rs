#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{Value, json};
use test_services::{MadeOnce, command_in_world, until_the_digest_of_can_be_kept};

const HOOK_FACTORY: &str = env!("CARGO_BIN_EXE_hook-factory");
const STATE: &str = "state";
const SESSION: &str = "0193b3c4-stash";
const FIRST_SECOND: i64 = 1_700_000_000;
const SECONDS_BETWEEN_COMMANDS: i64 = 100;
const APART: Duration = Duration::from_millis(2_100);

struct World {
    dir: tempfile::TempDir,
    clock: Cell<i64>,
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
            clock: Cell::new(FIRST_SECOND),
        };
        std::fs::create_dir(world.at("mine")).unwrap();
        world.git("mine", &["init", "-q", "-b", "main"]);
        for name in ["a", "b"] {
            world.write("mine", name, "first\n");
        }
        world.git("mine", &["add", "."]);
        world.git("mine", &["commit", "-q", "-m", "first"]);
        world.has_a_store_and_the_digest_of_the_program();
        world
    }

    fn has_a_store_and_the_digest_of_the_program(&self) {
        static MADE: MadeOnce = MadeOnce::new();
        MADE.put_in(self.dir.path(), |home| {
            until_the_digest_of_can_be_kept(Path::new(HOOK_FACTORY)).unwrap();
            let made = self
                .command(&["job", "sweep"])
                .env("HOME", home)
                .env("WF_STATE_DIR", home.join(STATE))
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        })
        .unwrap();
    }

    fn with_two_trees() -> World {
        let world = World::new();
        world.git(
            "mine",
            &["worktree", "add", "-q", "-b", "fix/b", "../theirs"],
        );
        world
    }

    fn with_two_detached_trees() -> World {
        let world = World::new();
        world.git("mine", &["checkout", "-q", "--detach"]);
        world.git("mine", &["worktree", "add", "-q", "--detach", "../theirs"]);
        world
    }

    fn was_last_written_at(&self, tree: &str, name: &str, second: i64) {
        let file = std::fs::File::options()
            .write(true)
            .open(self.at(tree).join(name))
            .unwrap();
        let since = Duration::from_secs(u64::try_from(second).unwrap());
        file.set_modified(UNIX_EPOCH + since).unwrap();
    }

    fn stashes_by_the_real_clock(&self, tree: &str) {
        self.write(tree, "a", &format!("changed in {tree}\n"));
        let just_written = self.at(tree).join("a").metadata().unwrap();
        self.clock.set(just_written.mtime());
        self.git_in_the_same_second(tree, &["stash", "-q"]);
    }

    fn at(&self, tree: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(tree)
    }

    fn write(&self, tree: &str, name: &str, text: &str) {
        std::fs::write(self.at(tree).join(name), text).unwrap();
    }

    fn git(&self, tree: &str, args: &[&str]) -> String {
        self.clock.set(self.clock.get() + SECONDS_BETWEEN_COMMANDS);
        self.git_in_the_same_second(tree, args)
    }

    fn git_in_the_same_second(&self, tree: &str, args: &[&str]) -> String {
        let output = command_in_world("git", self.dir.path())
            .current_dir(self.at(tree))
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .env("GIT_COMMITTER_DATE", format!("{} +0000", self.clock.get()))
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn stashes(&self, tree: &str, args: &[&str]) {
        self.write(tree, "a", &format!("changed in {tree}\n"));
        self.git(tree, &[&["stash", "push", "-q"], args].concat());
    }

    fn makes_an_entry_as_git_before_2_36_says_it(&self, tree: &str, last_part_of_branch: &str) {
        self.write(tree, "a", &format!("changed in {tree}\n"));
        let entry = self.git(tree, &["stash", "create"]);
        let says = format!("WIP on {last_part_of_branch}: 0123456 first");
        self.git(tree, &["stash", "store", "-m", &says, entry.trim()]);
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(HOOK_FACTORY, self.dir.path());
        command
            .args(args)
            .current_dir(self.at("mine"))
            .env("HOME", self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join(STATE))
            .env("HOOK_HANDLERS", "looks-first")
            .env("HOOK_PACKS", "ready=shared-stash")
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

    fn hook(&self, folder: &Path, event: &str, fields: &Value) -> Vec<u8> {
        let mut input = json!({"session_id": SESSION, "cwd": folder, "hook_event_name": event});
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
        if output.stdout.is_empty() {
            let log = self
                .command(&["log", "--json", "--limit", "10000"])
                .output()
                .unwrap();
            let log = String::from_utf8(log.stdout).unwrap();
            assert!(!log.contains("guard.broke"), "{log}");
        }
        output.stdout
    }

    fn before_in(&self, tree: &str, command: &str) -> Said {
        let call = json!({"tool_name": "Bash", "tool_input": {"command": command}});
        let said = self.hook(&self.at(tree), "PreToolUse", &call);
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

    fn refusal_in(&self, tree: &str, command: &str) -> String {
        match self.before_in(tree, command) {
            Said::Refusal(text) => text,
            said => panic!("{command}: {said:?}"),
        }
    }

    fn refusal(&self, command: &str) -> String {
        self.refusal_in("mine", command)
    }

    fn passes(&self, command: &str) {
        assert_eq!(self.before_in("mine", command), Said::Nothing, "{command}");
    }
}

#[test]
fn a_pop_is_refused_when_another_work_tree_stashed_last_and_the_sessions_own_entry_is_named() {
    let world = World::with_two_trees();
    world.stashes("mine", &[]);
    world.passes("git stash pop");
    world.stashes("theirs", &["-m", "half done"]);
    for (command, offered) in [
        ("git stash pop", "git stash pop 'stash@{1}'"),
        ("git stash pop --index", "git stash pop --index 'stash@{1}'"),
        ("git stash apply", "git stash apply 'stash@{1}'"),
        ("git stash drop -q", "git stash drop -q 'stash@{1}'"),
        ("git stash branch new", "git stash branch new 'stash@{1}'"),
    ] {
        let said = world.refusal(command);
        assert!(
            said.contains(&format!("in its place: {offered}\n")),
            "{said}"
        );
    }
    let said = world.refusal("git stash pop");
    let theirs = world.at("theirs").display().to_string();
    assert!(said.contains("- stash@{0}: on fix/b, "), "{said}");
    assert!(
        said.contains(&format!(" days old, made in {theirs}\n")),
        "{said}"
    );
    assert!(said.contains("- stash@{1}: on main, "), "{said}");
    assert!(said.contains("made in this work tree"), "{said}");
    assert!(said.contains("a commit on your own branch"), "{said}");
    assert!(said.contains("git worktree add --detach"), "{said}");
    assert_eq!(world.before_in("theirs", "git stash pop"), Said::Nothing);
    let said = world.refusal("cd ../theirs && git stash apply && cd ../mine && git stash pop");
    assert!(said.contains("another work tree made"), "{said}");
}

#[test]
fn a_named_entry_a_look_and_an_entry_the_call_makes_itself_pass() {
    let world = World::with_two_trees();
    world.stashes("mine", &[]);
    world.stashes("theirs", &[]);
    world.write("mine", "b", "mine\n");
    for command in [
        "git stash pop stash@{1}",
        "git stash pop 1",
        "git stash apply stash@{0}",
        "git stash list",
        "git stash show",
        "git stash show -p stash@{0}",
        "git stash && cargo test; git stash pop",
        "git stash push -m x && git stash apply && git stash drop",
        "git stash pop stash@{0} && git stash pop",
    ] {
        world.passes(command);
    }
    let said = world.refusal("git stash && git stash pop && git stash pop");
    assert!(said.contains("another work tree made"), "{said}");
}

#[test]
fn a_stash_with_nothing_to_put_away_makes_no_entry_so_the_pop_after_it_is_refused() {
    let world = World::with_two_trees();
    world.stashes("theirs", &[]);
    let said = world.refusal("git stash && cargo test; git stash pop");
    assert!(said.contains("has nothing to put away"), "{said}");
    assert!(
        said.contains("No entry is known to be this work tree's"),
        "{said}"
    );
    world.passes("echo mine > a; git stash && cargo test; git stash pop");
}

#[test]
fn a_command_that_only_reads_or_writes_elsewhere_leaves_an_empty_stash_empty() {
    let world = World::with_two_trees();
    world.write("mine", "new", "not tracked\n");
    world.stashes("theirs", &[]);
    for before in [
        "ls",
        "echo before",
        "cat a | grep -c first 2>/dev/null",
        "for name in a b; do cat $name; done",
        "git log -1 > ../log",
        "echo mine > another",
        "git fetch",
        "git switch -c other",
    ] {
        let said = world.refusal(&format!("{before}; git stash && cargo test; git stash pop"));
        assert!(said.contains("has nothing to put away"), "{said}");
    }
    world.refusal("ls; git stash; cargo test; git stash pop");
}

#[test]
fn a_change_the_call_makes_before_its_stash_is_what_the_pop_takes() {
    let world = World::with_two_trees();
    world.write("mine", "b", "second\n");
    world.git("mine", &["commit", "-q", "-a", "-m", "second"]);
    world.stashes("theirs", &[]);
    for before in [
        "echo mine > a",
        "git show HEAD~1:b > b",
        "git show HEAD~1:b > \"$file\"",
        "cargo fmt",
        "git checkout HEAD~1 -- b",
        "git restore --source HEAD~1 b",
        "git reset --soft HEAD~1",
        "git reset HEAD~1",
        "git rm -q b",
        "echo mine > new; git add new",
        "git stash apply stash@{0}",
    ] {
        world.passes(&format!("{before}; git stash && cargo test; git stash pop"));
    }
    world.passes("echo mine > new; git stash -u && cargo test; git stash pop");
}

#[test]
fn committing_or_discarding_a_file_written_in_the_call_leaves_nothing_to_stash() {
    let world = World::with_two_trees();
    world.stashes("theirs", &[]);
    for clears in [
        "git add a && git commit -m wip",
        "git commit -m wip -- a",
        "git checkout -- a",
        "git restore ./a",
        "git stash push -- a && git stash drop",
    ] {
        let said = world.refusal(&format!(
            "echo mine > a; {clears} && git stash; cargo test; git stash pop"
        ));
        assert!(said.contains("has nothing to put away"), "{clears}: {said}");
    }
    world.passes("echo mine > a; echo more > b; git checkout -- a; git stash; git stash pop");
}

#[test]
fn a_path_names_the_file_written_in_gits_working_directory() {
    let world = World::with_two_trees();
    std::fs::create_dir(world.at("mine").join("below")).unwrap();
    world.write("mine", "below/a", "first\n");
    world.git("mine", &["add", "below/a"]);
    world.git("mine", &["commit", "-q", "-m", "below"]);
    world.stashes("theirs", &[]);
    world.refusal("echo mine > below/a; git -C below checkout -- a; git stash; git stash pop");
    world.passes("echo mine > a; git -C below checkout -- a; git stash; git stash pop");
}

#[test]
fn redirects_without_a_program_write_before_the_stash() {
    let world = World::with_two_trees();
    world.stashes("theirs", &[]);
    for before in ["> a", "(echo one; echo two) > a"] {
        world.passes(&format!("{before}; git stash && cargo test; git stash pop"));
    }
    world.refusal("> a; git checkout -- a; git stash; git stash pop");
    world.refusal("> new; > ../log; (echo one; echo two) > /dev/null; git stash; git stash pop");
}

#[test]
fn a_stash_after_the_call_cleared_the_tree_makes_no_entry() {
    let world = World::with_two_trees();
    world.write("mine", "a", "mine\n");
    world.stashes("theirs", &[]);
    for clears in [
        "git commit -am wip",
        "git commit -m wip a",
        "git add a && git commit -m wip",
        "git add -A && git commit --author 'a <a@example.com>' -m wip",
        "cargo fmt; git add -A && git commit -m wip",
        "git checkout -- .",
        "git checkout a",
        "git checkout HEAD -- a",
        "git restore .",
        "git reset --hard",
        "git checkout -f",
        "git stash",
        "git stash; git stash drop",
    ] {
        let said = world.refusal(&format!(
            "{clears} && git stash; cargo test; git stash pop; git stash pop"
        ));
        assert!(said.contains("has nothing to put away"), "{said}");
    }
    let said = world.refusal("git stash; git stash; git stash pop; git stash pop");
    assert!(said.contains("has nothing to put away"), "{said}");
}

#[test]
fn a_stash_makes_an_entry_when_part_of_the_changes_is_left_or_comes_back() {
    let world = World::with_two_trees();
    world.write("mine", "a", "mine\n");
    world.write("mine", "b", "mine\n");
    world.stashes("theirs", &[]);
    for before in [
        "git commit -m wip a",
        "git add a && git commit -m wip",
        "git checkout -- a",
        "git add a && git checkout -- .",
        "git stash push -- a && git stash drop",
        "git stash && git stash pop",
        "git stash && git stash apply && git stash drop",
        "git commit -am wip && git reset HEAD~1",
        "git commit -am wip && echo more >> a",
    ] {
        world.passes(&format!(
            "{before} && git stash && cargo test; git stash pop"
        ));
    }
}

#[test]
fn a_pop_where_the_checkout_begins_is_judged_like_one_in_the_folder_itself() {
    let world = World::with_two_trees();
    world.stashes("mine", &[]);
    std::fs::create_dir(world.at("mine").join("below")).unwrap();
    let pops = [
        "cd \"$(git rev-parse --show-toplevel)\" && git stash pop",
        "cd $(git rev-parse --show-toplevel)/below && git stash pop",
        "top=$(git rev-parse --show-toplevel); cd \"$top\" && git stash pop",
        "git -C \"$(git rev-parse --show-toplevel)\" stash pop",
    ];
    for pop in pops {
        assert_eq!(world.before_in("mine/below", pop), Said::Nothing, "{pop}");
    }
    world.stashes("theirs", &[]);
    for pop in pops {
        let said = world.refusal_in("mine/below", pop);
        assert!(said.contains("another work tree made"), "{said}");
        assert!(said.contains("'stash@{1}'"), "{said}");
    }
}

#[test]
fn two_work_trees_with_a_detached_head_at_one_commit_are_told_apart() {
    let world = World::with_two_detached_trees();
    for tree in ["mine", "theirs"] {
        world.was_last_written_at(tree, "a", FIRST_SECOND);
    }
    world.stashes_by_the_real_clock("mine");
    world.passes("git stash pop");
    std::thread::sleep(APART);
    world.stashes_by_the_real_clock("theirs");
    let list = world.git("mine", &["stash", "list"]);
    assert_eq!(list.matches("(no branch)").count(), 2, "{list}");
    let said = world.refusal("git stash pop");
    assert!(said.contains("another work tree made"), "{said}");
    assert!(said.contains("git stash pop 'stash@{1}'"), "{said}");
    assert_eq!(world.before_in("theirs", "git stash pop"), Said::Nothing);
}

#[test]
fn an_entry_that_either_tree_may_have_made_is_refused_until_it_is_named() {
    let world = World::with_two_detached_trees();
    world.stashes("mine", &["--", "a"]);
    let said = world.refusal("git stash pop");
    assert!(said.contains("wf cannot tell"), "{said}");
    assert!(said.contains("git stash show -p 'stash@{0}'"), "{said}");
    world.passes("git stash pop stash@{0}");
}

#[test]
fn an_entry_of_part_of_a_tree_is_known_by_the_branch_its_tree_was_on_then() {
    let world = World::with_two_trees();
    world.stashes("mine", &["--", "a"]);
    world.git("mine", &["checkout", "-q", "-b", "later"]);
    world.passes("git stash pop");
    assert!(matches!(
        world.before_in("theirs", "git stash pop"),
        Said::Refusal(_)
    ));
}

#[test]
fn the_entry_of_a_work_tree_that_is_gone_is_nobody_elses() {
    let world = World::with_two_trees();
    world.stashes("theirs", &[]);
    world.git("mine", &["worktree", "remove", "../theirs"]);
    let listed = world.git("mine", &["stash", "list", "--format=%gs"]);
    let (as_git_says, _) = listed
        .strip_prefix("WIP ")
        .and_then(|rest| rest.split_once(':'))
        .unwrap();
    let said = world.refusal("git stash pop");
    let entry = format!("- stash@{{0}}: {as_git_says}, ");
    assert!(said.contains(&entry), "{said}");
    assert!(said.contains("wf cannot tell"), "{said}");
}

#[test]
fn the_entry_of_a_gone_work_tree_is_not_claimed_for_a_branch_that_ends_in_its_branchs_name() {
    let world = World::new();
    world.git("mine", &["checkout", "-q", "-b", "fix/b"]);
    world.git("mine", &["worktree", "add", "-q", "-b", "b", "../theirs"]);
    world.stashes("theirs", &[]);
    world.git("mine", &["worktree", "remove", "../theirs"]);
    for command in ["git stash pop", "git stash drop"] {
        let said = world.refusal(command);
        assert!(said.contains("- stash@{0}: on b, "), "{said}");
        assert!(said.contains("wf cannot tell"), "{said}");
    }
}

#[test]
fn an_entry_that_names_only_the_last_part_of_its_branch_is_known_by_that_part() {
    let world = World::with_two_trees();
    for (tree, last_part_of_branch) in [("mine", "main"), ("theirs", "b")] {
        world.makes_an_entry_as_git_before_2_36_says_it(tree, last_part_of_branch);
        world.git_in_the_same_second(tree, &["reset", "-q", "--hard"]);
    }
    assert_eq!(world.before_in("theirs", "git stash pop"), Said::Nothing);
    let said = world.refusal("git stash pop");
    assert!(said.contains("another work tree made"), "{said}");
    assert!(said.contains("- stash@{0}: on fix/b, "), "{said}");
    assert!(said.contains("git stash pop 'stash@{1}'"), "{said}");
}

#[test]
fn an_entry_whose_branch_may_be_either_trees_is_refused_until_it_is_named() {
    let world = World::with_two_trees();
    world.git("mine", &["checkout", "-q", "-b", "b"]);
    world.makes_an_entry_as_git_before_2_36_says_it("theirs", "b");
    world.git("theirs", &["checkout", "-q", "--", "a"]);
    for tree in ["mine", "theirs"] {
        let said = world.refusal_in(tree, "git stash pop");
        assert!(said.contains("wf cannot tell"), "{said}");
    }
}

#[test]
fn a_pop_is_refused_while_gits_list_of_work_trees_can_be_read_in_two_ways() {
    let world = World::with_two_trees();
    world.stashes("mine", &[]);
    world.passes("git stash pop");
    let named_like_the_list = "../parent\nbare\n\nworktree /topic";
    world.git(
        "mine",
        &["worktree", "add", "-q", "--detach", named_like_the_list],
    );
    let said = world.refusal("git stash pop");
    assert!(said.contains("wf cannot tell"), "{said}");
}

#[test]
fn stashes_of_one_second_are_not_guessed_at_without_a_branch() {
    let world = World::with_two_detached_trees();
    world.write("mine", "a", "mine\n");
    world.write("theirs", "a", "theirs\n");
    world.git("mine", &["stash", "-q"]);
    world.git_in_the_same_second("theirs", &["stash", "-q"]);
    for tree in ["mine", "theirs"] {
        world.was_last_written_at(tree, "a", world.clock.get());
    }
    for tree in ["mine", "theirs"] {
        let said = world.refusal_in(tree, "git stash pop");
        assert!(said.contains("wf cannot tell"), "{said}");
    }
}

#[test]
fn a_clear_is_refused_while_others_have_entries_and_names_the_sessions_own() {
    let world = World::with_two_trees();
    world.stashes("mine", &[]);
    world.passes("git stash clear");
    world.stashes("theirs", &[]);
    world.stashes("mine", &[]);
    let said = world.refusal("git stash clear");
    assert!(
        said.contains("run: git stash drop 'stash@{2}' && git stash drop 'stash@{0}'\n"),
        "{said}"
    );
    world.git("mine", &["stash", "drop", "-q", "stash@{1}"]);
    world.passes("git stash clear");
}

#[test]
fn a_stash_that_takes_what_was_changed_before_the_session_is_warned_about_with_the_paths() {
    let world = World::new();
    world.write("mine", "a", "theirs\n");
    let start = json!({"source": "startup"});
    world.hook(&world.at("mine"), "SessionStart", &start);
    let Said::Warning(said) = world.before_in("mine", "git stash") else {
        panic!("no warning");
    };
    assert!(said.contains("leave those files where they are"), "{said}");
    world.write("mine", "b", "mine\n");
    world.write("mine", "new", "mine\n");
    for (command, offered) in [
        ("git stash", "`git stash push -- b`"),
        ("git stash push -m wip", "`git stash push -- b`"),
        (
            "git stash -u",
            "`git stash push --include-untracked -- b new`",
        ),
    ] {
        let Said::Warning(said) = world.before_in("mine", command) else {
            panic!("no warning of {command}");
        };
        assert!(said.contains("before this session began: a."), "{said}");
        assert!(said.contains(offered), "{said}");
    }
    world.passes("git stash push -- b");
    world.passes("git stash && cargo test; git stash pop");
}
