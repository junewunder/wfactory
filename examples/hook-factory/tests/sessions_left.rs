#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const ONE: &str = "session-one";
const TWO: &str = "session-two";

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

fn shell(command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_use_id": command, "tool_input": {"command": command}, "tool_response": {}})
}

fn a_second_later() {
    std::thread::sleep(std::time::Duration::from_millis(1100));
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(world.at("config/projects/a-project")).unwrap();
        std::fs::create_dir(world.at("repo")).unwrap();
        sh(
            &world.at("repo"),
            "git init -q -b main; for f in one two three; do echo first > $f; done; git add .; git commit -qm first; git init -q --bare ../origin.git; git remote add origin ../origin.git; git push -q origin main; git worktree add -q -b side ../linked",
        );
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn command(&self, folder: &str, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at(folder))
            .env("HOME", self.at(""))
            .env("CLAUDE_CONFIG_DIR", self.at("config"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_TOGETHER", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn hook(&self, session: &str, folder: &str, event: &str, fields: &Value) {
        self.hook_with(|_| {}, session, folder, event, fields);
    }

    fn hook_with(
        &self,
        set: impl Fn(&mut Command),
        session: &str,
        folder: &str,
        event: &str,
        fields: &Value,
    ) {
        let mut input =
            json!({"session_id": session, "cwd": self.at(folder), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut command = self.command("repo", &["hook", "claude-code"]);
        set(&mut command);
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
    }

    fn starts(&self, session: &str, asked: &str) {
        let line = json!({
            "type": "user", "uuid": "u", "sessionId": session, "entrypoint": "cli",
            "timestamp": "2026-01-01T00:00:00Z", "cwd": self.at("repo"),
            "message": {"role": "user", "content": asked},
        });
        let transcript = format!("config/projects/a-project/{session}.jsonl");
        std::fs::write(self.at(&transcript), format!("{line}\n")).unwrap();
        self.hook(
            session,
            "repo",
            "SessionStart",
            &json!({"source": "startup"}),
        );
    }

    fn asks(&self, session: &str, folder: &str, event: &str, command: &str) {
        self.hook(session, folder, event, &shell(command));
    }

    fn runs(&self, session: &str, folder: &str, script: &str) {
        self.asks(session, folder, "PreToolUse", script);
        sh(&self.at(folder), script);
        self.asks(session, folder, "PostToolUse", script);
    }

    fn ends(&self, session: &str) {
        self.hook(session, "repo", "SessionEnd", &json!({}));
    }

    fn told(&self, folder: &str, args: &[&str]) -> String {
        let args = [args, &["sessions", "left"]].concat();
        let output = self.command(folder, &args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn left(&self) -> Value {
        serde_json::from_str(&self.told("repo", &["--json"])).unwrap()
    }
}

fn sessions(left: &Value) -> Vec<&str> {
    let mut ids: Vec<&str> = left["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    ids
}

fn of<'l>(left: &'l Value, session: &str) -> &'l Value {
    left["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == session)
        .unwrap_or_else(|| panic!("{session} is not in {left:#}"))
}

fn paths(part: &Value) -> Vec<&str> {
    part["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect()
}

fn holds_nothing(part: &Value) -> bool {
    ["uncommitted", "stashes", "commits"]
        .iter()
        .all(|kind| part[*kind] == json!([]))
}

#[test]
fn a_file_in_a_linked_tree_and_a_stash_in_the_main_checkout_are_one_entry_found_from_either() {
    let world = World::new();
    world.starts(ONE, "greet the reader");
    world.runs(ONE, "linked", "echo more >> one; echo new > new");
    world.runs(
        ONE,
        "repo",
        "echo x >> two; printf 'a\\nb\\nc\\n' > untracked; git stash push -q -u",
    );
    world.runs(
        ONE,
        "linked",
        "echo more >> three; git commit -qm 'On three' three",
    );
    world.ends(ONE);

    let left = world.left();
    assert_eq!(sessions(&left), [ONE], "{left:#}");
    let entry = of(&left, ONE);
    assert_eq!(entry["asked"]["first"], "greet the reader");
    assert!(entry["ended_at"].is_string(), "{entry:#}");
    let uncommitted = &entry["uncommitted"][0];
    assert_eq!(uncommitted["work_tree"], json!(world.at("linked")));
    assert_eq!(paths(uncommitted), ["new", "one"]);
    assert_eq!(uncommitted["lines"], 2);
    let stash = &entry["stashes"][0];
    assert_eq!(paths(stash), ["two", "untracked"]);
    assert_eq!(stash["lines"], 4);
    assert_eq!(stash["perhaps_its"], false);
    let commit = &entry["commits"][0];
    assert_eq!(
        (&commit["subject"], &commit["branch"]),
        (&json!("On three"), &json!("side"))
    );
    assert!(holds_nothing(&left["session_not_known"]), "{left:#}");

    let told = world.told("repo", &[]);
    assert_eq!(told, world.told("linked", &[]));
    for says in [
        "Session session-one (claude-code), ended ",
        "  Asked: greet the reader\n",
        "on side, last changed ",
        ": 2 lines in 2 files\n    new, 1 line\n    one, 1 line\n",
        "  stash@{0} \"WIP on main: ",
        ": 4 lines in 2 files\n    two, 1 line\n    untracked, 3 lines\n",
        "\"On three\" on no remote, on side, made ",
    ] {
        assert!(told.contains(says), "{says:?} is not in {told}");
    }
}

#[test]
fn a_file_changed_again_is_under_both_sessions_until_it_is_committed() {
    let world = World::new();
    world.starts(ONE, "first");
    world.runs(ONE, "repo", "echo one >> one; echo one >> two");
    world.ends(ONE);
    world.starts(TWO, "second");
    world.runs(TWO, "repo", "echo two >> one");

    let while_open = world.left();
    assert_eq!(sessions(&while_open), [ONE]);
    assert_eq!(while_open["open_sessions_left_out"], 1);
    let told = world.told("repo", &[]);
    assert!(
        told.contains("one, 2 lines, also changed since by session session-two"),
        "{told}"
    );
    assert!(
        told.ends_with("Left out: the work of 1 open session.\n"),
        "{told}"
    );

    world.ends(TWO);
    let told = world.told("repo", &[]);
    assert!(
        told.contains("also changed since by session session-two"),
        "{told}"
    );
    assert!(
        told.contains("also changed before by session session-one"),
        "{told}"
    );
    assert!(!told.contains("Left out"), "{told}");

    sh(&world.at("repo"), "echo hand >> two");
    let told = world.told("repo", &[]);
    assert!(
        told.contains("two, 2 lines, changed since by no session known"),
        "{told}"
    );

    a_second_later();
    sh(
        &world.at("repo"),
        "git commit -qam all; git push -q origin main; echo hand >> one",
    );
    let left = world.left();
    assert_eq!(sessions(&left), [""; 0], "{left:#}");
    assert_eq!(paths(&left["session_not_known"]["uncommitted"][0]), ["one"]);
}

#[test]
fn committing_only_part_of_a_change_keeps_its_session_after_later_edits() {
    let world = World::new();
    world.starts(ONE, "write both lines");
    world.runs(
        ONE,
        "repo",
        "for f in one two three; do echo x >> $f; git add $f; done; echo y >> one; echo y >> two",
    );
    a_second_later();
    world.runs(ONE, "repo", "git commit -qm staged");
    world.ends(ONE);
    sh(
        &world.at("repo"),
        "echo more >> three; git commit -qm more three; git push -q origin main",
    );
    a_second_later();
    world.starts(TWO, "add another line");
    world.runs(TWO, "repo", "echo later >> one; echo later >> three");
    world.ends(TWO);
    sh(&world.at("repo"), "echo hand >> two");

    let left = world.left();
    let first = &of(&left, ONE)["uncommitted"][0];
    let second = &of(&left, TWO)["uncommitted"][0];
    assert_eq!(paths(first), ["one", "two"], "{left:#}");
    assert_eq!(paths(second), ["one", "three"], "{left:#}");
    assert!(holds_nothing(&left["session_not_known"]), "{left:#}");
    let told = world.told("repo", &[]);
    for says in [
        "one, 2 lines, perhaps by this session, also changed since by session session-two",
        "one, 2 lines, also changed before by session session-one",
        "two, 2 lines, perhaps by this session, changed since by no session known",
    ] {
        assert!(told.contains(says), "{says:?} in {told}");
    }
}

#[test]
fn a_possible_partial_commit_by_an_open_session_does_not_hide_a_later_edit() {
    let world = World::new();
    world.starts(ONE, "write");
    world.runs(ONE, "repo", "echo mine >> one");
    let before = world.left();
    assert_eq!(before["open_sessions_left_out"], 1);
    assert!(holds_nothing(&before["session_not_known"]), "{before:#}");

    a_second_later();
    sh(
        &world.at("repo"),
        "echo hand >> one; git commit -qam both; echo later >> one",
    );

    let left = world.left();
    assert_eq!(left["open_sessions_left_out"], 0, "{left:#}");
    assert_eq!(
        trees_with_uncommitted_work(&left["session_not_known"]),
        [(world.at("repo"), vec!["one"])],
        "{left:#}"
    );
}

#[test]
fn work_from_before_the_notes_names_no_session_however_near_one_ran() {
    let world = World::new();
    sh(
        &world.at("repo"),
        "echo x >> two; git stash push -q; echo x >> one; git switch -qc old; echo x >> three; git commit -qm old three",
    );
    world.starts(ONE, "look around");
    world.runs(ONE, "repo", "true");
    world.ends(ONE);
    let left = world.left();
    assert_eq!(sessions(&left), [""; 0], "{left:#}");
    let unknown = &left["session_not_known"];
    assert_eq!(paths(&unknown["uncommitted"][0]), ["one"]);
    assert_eq!(unknown["uncommitted"][0]["branch"], "old");
    assert_eq!(unknown["stashes"][0]["branch"], "main");
    assert_eq!(unknown["commits"][0]["branch"], "old");
    for (kind, date) in [
        ("uncommitted", "last_changed_at"),
        ("stashes", "at"),
        ("commits", "at"),
    ] {
        assert!(unknown[kind][0][date].is_string(), "{unknown:#}");
    }
    let told = world.told("repo", &[]);
    assert!(told.starts_with("Session not known\n"), "{told}");
}

#[test]
fn a_popped_stash_and_what_is_now_in_the_default_branch_are_not_listed() {
    let world = World::new();
    world.starts(ONE, "tidy");
    world.runs(ONE, "repo", "echo x >> two; git stash push -q");
    world.runs(ONE, "repo", "git stash pop -q; git checkout -q two");
    world.runs(
        ONE,
        "repo",
        "echo landed >> one; echo new > new; git stash push -q -u",
    );
    world.runs(
        ONE,
        "linked",
        "echo landed >> one; echo new > new; git add .; git commit -qm 'on side'; for v in v1 v2; do echo $v > three; git commit -qm $v three; done; echo landed >> two",
    );
    world.ends(ONE);
    let left = world.left();
    assert_eq!(of(&left, ONE)["stashes"].as_array().unwrap().len(), 1);

    sh(
        &world.at("repo"),
        "for f in one two; do echo landed >> $f; done; echo new > new; echo v2 > three; git add .; git commit -qm squashed; echo later >> two; git commit -qam later; git push -q origin main",
    );
    let left = world.left();
    assert!(holds_nothing(&left["session_not_known"]), "{left:#}");
    assert_eq!(sessions(&left), [""; 0], "{left:#}");
    assert_eq!(world.told("repo", &[]), "No unfinished work was found.\n");
}

#[test]
fn what_is_made_while_a_call_runs_is_surely_a_sessions_only_when_its_call_asks_for_it() {
    let world = World::new();
    world.starts(ONE, "build");
    world.starts(TWO, "stash");
    world.asks(ONE, "repo", "PreToolUse", "make");
    world.runs(TWO, "repo", "echo x >> two; git stash push -q");
    world.asks(ONE, "repo", "PostToolUse", "make");
    world.ends(ONE);
    world.ends(TWO);
    let left = world.left();
    assert_eq!(sessions(&left), [TWO], "{left:#}");
    assert_eq!(of(&left, TWO)["stashes"][0]["perhaps_its"], false);

    sh(
        &world.at("repo"),
        "id=$(git rev-parse stash@{0}); git stash drop -q; echo $id > ../id",
    );
    a_second_later();
    world.runs(ONE, "repo", "git stash store -m again $(cat ../id)");
    world.ends(ONE);
    assert_eq!(sessions(&world.left()), [TWO]);

    world.starts(ONE, "build");
    world.asks(ONE, "repo", "PreToolUse", "make");
    sh(
        &world.at("repo"),
        "echo x >> two; git stash push -q; echo x >> one; git commit -qam 'By hand'",
    );
    world.asks(ONE, "repo", "PostToolUse", "make");
    world.ends(ONE);
    let left = world.left();
    let entry = of(&left, ONE);
    assert_eq!(entry["stashes"][0]["perhaps_its"], true);
    assert_eq!(entry["commits"][0]["perhaps_its"], true);
    let told = world.told("repo", &[]);
    assert_eq!(
        told.matches(", perhaps by this session").count(),
        2,
        "{told}"
    );
}

#[test]
fn a_commit_no_call_made_is_under_the_session_that_wrote_what_it_holds() {
    let world = World::new();
    world.starts(ONE, "write");
    world.runs(ONE, "linked", "echo written >> one");
    world.ends(ONE);
    sh(
        &world.at("linked"),
        "git commit -qam 'by hand'; echo hand >> two; git commit -qam 'all by hand'",
    );
    let left = world.left();
    assert_eq!(of(&left, ONE)["commits"][0]["subject"], "by hand");
    let unknown = &left["session_not_known"]["commits"];
    assert_eq!(unknown[0]["subject"], "all by hand");
    assert_eq!(unknown.as_array().unwrap().len(), 1);
}

#[test]
fn a_file_replaced_later_on_its_branch_is_left_only_where_the_later_one_did_not_land() {
    let world = World::new();
    sh(
        &world.at("linked"),
        "echo v1 > one; echo kept > two; git commit -qam v1; echo v2 > one; git commit -qam v2; echo v3 > one; git commit -qam v3",
    );
    sh(
        &world.at("repo"),
        "echo v2 > one; git commit -qam squashed; git push -q origin main",
    );
    let left = world.left();
    let commits = left["session_not_known"]["commits"].as_array().unwrap();
    let left: Vec<_> = commits
        .iter()
        .map(|commit| (commit["subject"].as_str().unwrap(), paths(commit)))
        .collect();
    assert_eq!(left, [("v3", vec!["one"]), ("v1", vec!["two"])]);
}

#[test]
fn a_branch_that_merged_the_default_branch_before_its_squash_is_not_listed() {
    let world = World::new();
    sh(
        &world.at("repo"),
        "seq 9 > one; git commit -qam lines; git push -q origin main",
    );
    sh(
        &world.at("linked"),
        "git merge -q main; sed s/1/side/ one > new; mv new one; git commit -qam mine",
    );
    sh(
        &world.at("repo"),
        "sed s/9/main/ one > new; mv new one; git commit -qam theirs; git push -q origin main",
    );
    sh(&world.at("linked"), "git merge -q --no-edit main");
    assert_eq!(
        world.left()["session_not_known"]["commits"][0]["subject"],
        "mine"
    );
    sh(
        &world.at("repo"),
        "git merge -q --squash side; git commit -qm squashed; git push -q origin main",
    );
    assert_eq!(world.told("repo", &[]), "No unfinished work was found.\n");
}

#[test]
fn a_rebased_commit_keeps_the_session_that_made_it_whoever_rebased_it() {
    let world = World::new();
    sh(
        &world.at(""),
        "git clone -q origin.git upstream; cd upstream; seq 9 > one; git commit -qam lines; git push -q origin main; cd ../repo; git pull -q origin main",
    );
    world.starts(ONE, "write");
    world.starts(TWO, "write too");
    world.runs(
        TWO,
        "repo",
        "echo two > two; git commit -qam 'By two'; echo 2 >> two; git commit -qam 'By two again'",
    );
    a_second_later();
    world.runs(
        ONE,
        "repo",
        "echo v1 >> one; git commit -qam 'By one'; echo v2 >> one; git commit -qam 'By one again'",
    );
    sh(
        &world.at("repo"),
        "echo hand > three; git commit -qam 'By hand'",
    );
    sh(
        &world.at("upstream"),
        "sed s/1/upstream/ one > new; mv new one; git commit -qam upstream; git push -q origin main",
    );
    world.runs(ONE, "repo", "git fetch -q; git rebase -q origin/main");
    world.ends(ONE);
    world.ends(TWO);

    let subjects = |part: &Value| -> Vec<String> {
        let commits = part["commits"].as_array().unwrap();
        let mut subjects: Vec<String> = commits
            .iter()
            .map(|commit| {
                assert_eq!(commit["perhaps_its"], false, "{commit:#}");
                commit["subject"].as_str().unwrap().to_owned()
            })
            .collect();
        subjects.sort_unstable();
        subjects
    };
    let is_right = || {
        let left = world.left();
        assert_eq!(subjects(of(&left, ONE)), ["By one", "By one again"]);
        assert_eq!(subjects(of(&left, TWO)), ["By two", "By two again"]);
        assert_eq!(subjects(&left["session_not_known"]), ["By hand"]);
    };
    is_right();

    sh(
        &world.at("upstream"),
        "echo more > more; git add more; git commit -qm more; git push -q origin main",
    );
    sh(
        &world.at("repo"),
        "git fetch -q origin; git rebase -q origin/main",
    );
    is_right();
}

#[test]
fn work_taken_back_out_of_a_commit_is_still_the_sessions_that_wrote_it() {
    let world = World::new();
    world.starts(TWO, "begin");
    world.runs(TWO, "repo", "echo two >> one");
    world.ends(TWO);
    world.starts(ONE, "write");
    world.runs(
        ONE,
        "repo",
        "echo written >> one; rm three; git commit -qam 'In one'",
    );
    world.runs(
        ONE,
        "linked",
        "echo written >> two; git commit -qam 'In linked'",
    );
    a_second_later();
    world.runs(ONE, "repo", "git reset -q --soft HEAD~1");
    world.runs(ONE, "linked", "git reset -q HEAD~1");
    world.ends(ONE);

    let left = world.left();
    assert!(holds_nothing(&left["session_not_known"]), "{left:#}");
    let trees = of(&left, ONE)["uncommitted"].as_array().unwrap();
    assert_eq!(trees.len(), 2, "{left:#}");
    assert_eq!(paths(&trees[0]), ["one", "three"]);
    assert_eq!(paths(&trees[1]), ["two"]);
    let before = &trees[0]["files"][0]["also_changed_by"][0];
    assert_eq!(
        (&before["session"]["id"], &before["changed_it"]),
        (&json!(TWO), &json!("before"))
    );
    assert_eq!(paths(&of(&left, TWO)["uncommitted"][0]), ["one"]);

    sh(
        &world.at("repo"),
        "git commit -qam 'By hand'; git push -q origin main; echo hand > one",
    );
    let left = world.left();
    assert_eq!(
        paths(&left["session_not_known"]["uncommitted"][0]),
        ["one"],
        "{left:#}"
    );
}

const COMMITS: &str = "echo written >> one; echo written >> two; git commit -qam 'In one'";

fn trees_with_uncommitted_work(entry: &Value) -> Vec<(PathBuf, Vec<&str>)> {
    let trees = entry["uncommitted"].as_array().unwrap();
    let mut trees: Vec<_> = trees
        .iter()
        .map(|tree| (tree["work_tree"].as_str().unwrap().into(), paths(tree)))
        .collect();
    trees.sort_unstable();
    trees
}

#[test]
fn work_taken_back_out_of_a_commit_stays_its_sessions_when_the_file_is_edited_afterwards() {
    let world = World::new();
    let resets = [
        ("linked", "git reset -q HEAD~1"),
        ("repo", "git reset -q --soft HEAD~1"),
    ];
    world.starts(ONE, "write");
    world.starts(TWO, "write too");
    for (tree, _) in resets {
        world.runs(ONE, tree, COMMITS);
    }
    a_second_later();
    for (tree, reset) in resets {
        world.runs(ONE, tree, reset);
    }
    a_second_later();
    for (tree, _) in resets {
        world.runs(TWO, tree, "echo two >> one");
        sh(&world.at(tree), "echo hand >> two");
    }
    world.ends(ONE);
    world.ends(TWO);

    let left = world.left();
    assert!(holds_nothing(&left["session_not_known"]), "{left:#}");
    let in_both = |paths: &[&'static str]| resets.map(|(tree, _)| (world.at(tree), paths.to_vec()));
    assert_eq!(
        trees_with_uncommitted_work(of(&left, ONE)),
        in_both(&["one", "two"])
    );
    assert_eq!(
        trees_with_uncommitted_work(of(&left, TWO)),
        in_both(&["one"])
    );
    let told = world.told("repo", &[]);
    for says in [
        "one, 2 lines, also changed since by session session-two",
        "one, 2 lines, also changed before by session session-one",
        "two, 2 lines, changed since by no session known",
    ] {
        assert_eq!(told.matches(says).count(), 2, "{says:?} in {told}");
    }
}

#[test]
fn work_that_went_from_the_file_with_its_commit_is_no_longer_its_sessions() {
    let world = World::new();
    let by_hand = [
        ("linked", "git reset -q --hard HEAD~1"),
        ("reverted", "git revert --no-edit HEAD"),
        ("switched", "git switch -q --detach main"),
    ];
    sh(
        &world.at("repo"),
        "for tree in reverted switched; do git worktree add -q -b $tree ../$tree; done",
    );
    world.starts(ONE, "write");
    world.starts(TWO, "undo");
    for tree in by_hand.map(|(tree, _)| tree).into_iter().chain(["repo"]) {
        world.runs(ONE, tree, COMMITS);
    }
    a_second_later();
    world.runs(TWO, "repo", "git reset -q --hard HEAD~1");
    for (tree, undoes) in by_hand {
        sh(&world.at(tree), undoes);
    }
    a_second_later();
    world.runs(TWO, "repo", "echo two >> one");
    for (tree, _) in by_hand {
        sh(&world.at(tree), "echo hand >> one");
    }
    world.ends(ONE);
    world.ends(TWO);

    let left = world.left();
    let of_one = left["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["id"] == ONE)
        .flat_map(trees_with_uncommitted_work);
    assert_eq!(of_one.collect::<Vec<_>>(), [], "{left:#}");
    assert_eq!(
        trees_with_uncommitted_work(of(&left, TWO)),
        [(world.at("repo"), vec!["one"])]
    );
    assert_eq!(
        trees_with_uncommitted_work(&left["session_not_known"]),
        by_hand.map(|(tree, _)| (world.at(tree), vec!["one"]))
    );
}

#[test]
fn a_commit_that_lands_during_the_look_after_another_call_is_listed_once() {
    const COMMITS_BEFORE_A_STATUS: &str = "#!/bin/sh\ncase \" $* \" in *' status '*) if mkdir \"$COMMITTED\" 2>/dev/null; then \"$REAL_GIT\" -c user.name=a -c user.email=a@example.com commit -qam 'By two' || exit 1; fi;; esac\nexec \"$REAL_GIT\" \"$@\"\n";
    let world = World::new();
    std::fs::create_dir(world.at("bin")).unwrap();
    os::write_program(world.at("bin/git"), COMMITS_BEFORE_A_STATUS).unwrap();
    world.starts(ONE, "look around");
    world.starts(TWO, "commit");
    sh(&world.at("repo"), "echo x >> one");
    world.asks(ONE, "repo", "PreToolUse", "make");
    let commits = "git commit -qam 'By two'";
    world.asks(TWO, "repo", "PreToolUse", commits);
    let path = std::env::var("PATH").unwrap();
    let real_git = std::env::split_paths(&path)
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let with_that_git = |command: &mut Command| {
        command
            .env("PATH", format!("{}:{path}", world.at("bin").display()))
            .env("REAL_GIT", &real_git)
            .env("COMMITTED", world.at("committed"));
    };
    world.hook_with(with_that_git, ONE, "repo", "PostToolUse", &shell("make"));
    assert!(world.at("committed").is_dir());
    world.asks(TWO, "repo", "PostToolUse", commits);
    world.ends(ONE);
    world.ends(TWO);
    let left = world.left();
    assert_eq!(sessions(&left), [TWO], "{left:#}");
    assert_eq!(of(&left, TWO)["commits"].as_array().unwrap().len(), 1);
}
