#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use support::HOLDS_THE_DIGEST_OF_THE_FACTORY;
use test_services::command_in_world;

const ONE: &str = "session-one";
const TWO: &str = "session-two";
const THREE: &str = "session-three";
const GIT_THAT_COUNTS: &str =
    "#!/bin/sh\necho \"$*\" >> \"$GIT_CALLS\"\nexec \"$REAL_GIT\" \"$@\"\n";

struct World {
    dir: tempfile::TempDir,
}

fn in_git(command: &mut Command) -> &mut Command {
    command
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", "a")
        .env("GIT_COMMITTER_EMAIL", "a@example.com")
}

fn sh(folder: &Path, script: &str) -> String {
    let mut command = command_in_world("sh", folder);
    command.args(["-ec", script]).current_dir(folder);
    let ran = in_git(&mut command).output().unwrap();
    assert!(ran.status.success(), "{script}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn a_second_later() {
    std::thread::sleep(std::time::Duration::from_millis(1100));
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.at("repo")).unwrap();
        sh(
            &world.at("repo"),
            "git init -q -b main; for f in one two three; do echo first > $f; done; git add .; GIT_AUTHOR_DATE=2026-01-01T00:00:00Z GIT_COMMITTER_DATE=2026-01-01T00:00:00Z git commit -qm first; git worktree add -q -b side ../other",
        );
        let git = world.at("bin/git");
        std::fs::create_dir(git.parent().unwrap()).unwrap();
        os::write_program(&git, GIT_THAT_COUNTS).unwrap();
        world.hook(ONE, "repo", "SessionStart", &json!({"source": "startup"}));
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn command(&self, folder: &str, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap();
        let real_git = std::env::split_paths(&path)
            .map(|folder| folder.join("git"))
            .find(|git| git.is_file())
            .unwrap();
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at(folder))
            .env("HOME", self.at(""))
            .env("WF_STATE_DIR", self.at("state"))
            .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_THE_FACTORY)
            .env("HOOK_TOGETHER", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .env("REAL_GIT", real_git)
            .env("GIT_CALLS", self.at("git-calls"))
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
        let mut input =
            json!({"session_id": session, "cwd": self.at(folder), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut child = self
            .command("repo", &["hook", "claude-code"])
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
    }

    fn call(&self, session: &str, event: &str, command: &str) {
        self.call_in("repo", session, event, command);
    }

    fn call_in(&self, folder: &str, session: &str, event: &str, command: &str) {
        let call = json!({"tool_name": "Bash", "tool_use_id": command, "tool_input": {"command": command}, "tool_response": {}});
        self.hook(session, folder, event, &call);
    }

    fn runs(&self, session: &str, script: &str) {
        self.call(session, "PreToolUse", script);
        sh(&self.at("repo"), script);
        self.call(session, "PostToolUse", script);
    }

    fn told(&self, folder: &str) -> String {
        let output = self
            .command(folder, &["sessions", "of", "HEAD"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn of(&self, commit: &str) -> Value {
        let args = ["--json", "sessions", "of", commit];
        let output = self.command("repo", &args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn makers(&self, commit: &str) -> Vec<String> {
        ids(&self.of(commit)["made_by"])
    }

    fn git_calls(&self) -> Vec<String> {
        let path = self.at("git-calls");
        let calls = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(&path, "").unwrap();
        calls.lines().map(str::to_owned).collect()
    }
}

fn ids(sessions: &Value) -> Vec<String> {
    let sessions = sessions.as_array().unwrap().iter();
    sessions
        .map(|session| session["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_quiet_commit_of_a_script_and_one_in_another_work_tree_are_noted_and_an_older_one_is_not_known()
{
    let world = World::new();
    sh(
        &world.at("repo"),
        "echo 'echo x >> one; git commit -qam quiet; git switch -q -c gone; echo x >> one; git commit -qam left; git switch -q main' > ../ship.sh",
    );
    world.runs(ONE, "sh ../ship.sh");
    world.runs(
        TWO,
        "echo x >> ../other/two; git -C ../other commit -qam elsewhere",
    );
    world.runs(
        TWO,
        "echo; git worktree add -q ../brief; echo x >> ../brief/two; git -C ../brief commit -qam brief; git worktree remove ../brief",
    );
    for (commit, by) in [("main", ONE), ("gone", ONE), ("side", TWO), ("brief", TWO)] {
        assert_eq!(world.makers(commit), [by], "{commit}");
    }
    assert_eq!(world.of("side")["made_by"][0]["perhaps"], false);
    let told = world.told("other");
    assert!(told.contains("\"elsewhere\""), "{told}");
    assert!(
        told.contains("\n  By session session-two (claude-code)"),
        "{told}"
    );

    let before = world.of("main~1");
    assert_eq!(before["known"], false, "{before:#}");
    sh(&world.at("repo"), "git switch -q --detach main~1");
    let told = world.told("repo");
    assert!(told.ends_with("\n  By: not known\n"), "{told}");
}

#[test]
fn commits_brought_in_by_a_fetch_a_pull_or_a_merge_are_nobodys_and_the_merge_is_its_makers() {
    let world = World::new();
    sh(
        &world.at("repo"),
        "git clone -q . ../upstream; cd ../upstream; for n in 1 2 3; do echo $n > new$n; git add .; git commit -qm up$n; git branch up$n; done; cd ../other; echo x >> two; git commit -qam aside; git switch -q -c ahead main; echo x > ahead; git add .; git commit -qm ahead",
    );
    world.runs(ONE, "git fetch -q ../upstream up1:up1");
    world.runs(ONE, "git pull -q --ff-only ../upstream up2");
    world.runs(ONE, "git merge -q --no-edit side");
    world.runs(
        ONE,
        "git switch -q -c renamed; git branch -m again; git merge -q --no-edit ahead",
    );
    world.runs(ONE, "git pull -q --no-rebase --no-edit ../upstream up3");
    for brought in ["up1", "again~1^2", "again^2", "side", "ahead"] {
        let of = world.of(brought);
        assert_eq!(of["known"], false, "{brought}: {of:#}");
    }
    for made in ["main", "again", "again~1"] {
        assert_eq!(world.makers(made), [ONE], "{made}");
    }
}

#[test]
fn a_rebased_commit_leads_to_the_session_that_wrote_it_and_an_amended_one_to_both() {
    let world = World::new();
    world.runs(
        ONE,
        "for n in 1 2 3; do echo $n > new$n; git add .; git commit -qm write$n; done",
    );
    sh(
        &world.at("repo"),
        "echo x > hand; git add .; git commit -qm hand; cd ../other; echo x >> two; git commit -qam base",
    );
    a_second_later();
    let old = sh(&world.at("repo"), "git rev-parse HEAD~1");
    world.runs(TWO, "git rebase -q side");
    for rebased in ["HEAD~1", "HEAD~2", "HEAD~3"] {
        let of = world.of(rebased);
        assert_eq!(ids(&of["made_by"]), [ONE], "{of:#}");
        assert_eq!(of["made_by"][0]["perhaps"], false, "{of:#}");
        assert_eq!(ids(&of["rebased_by"]), [TWO], "{of:#}");
    }
    assert_eq!(world.of("HEAD~1")["replaces"][0]["commit"], old);
    assert_eq!(world.of("HEAD")["known"], false);

    world.runs(TWO, "echo x > two2; git add .; git commit -qm two; echo y > new2; git commit -qa --fixup HEAD~3");
    let squashes = "GIT_EDITOR='sed -i.old 1s/^/Reworded/' GIT_SEQUENCE_EDITOR='sed -i.old 1s/pick/reword/' git rebase -q -i --autosquash side";
    world.runs(TWO, squashes);
    let subjects = sh(&world.at("repo"), "git log --format=%s side..");
    assert_eq!(subjects, "two\nhand\nwrite3\nwrite2\nRewordedwrite1");
    for (rebased, by) in [
        ("HEAD", &[TWO][..]),
        ("HEAD~2", &[ONE]),
        ("HEAD~3", &[ONE, TWO]),
        ("HEAD~4", &[ONE]),
    ] {
        let mut makers = world.makers(rebased);
        makers.sort_unstable();
        assert_eq!(makers, by, "{rebased}");
    }

    world.runs(ONE, "echo z > two2; git commit -qa --amend -m better");
    let of = world.of("HEAD");
    assert_eq!(ids(&of["made_by"]), [ONE], "{of:#}");
    assert_eq!(ids(&of["replaces"][0]["made_by"]), [TWO], "{of:#}");
}

#[test]
fn a_rebase_that_stops_on_a_conflict_and_goes_on_in_another_call_still_leads_to_the_writer() {
    let world = World::new();
    world.runs(
        ONE,
        "echo a > new; git add .; git commit -qm new; echo mine > one; git commit -qam mine; echo b > last; git add .; git commit -qm last",
    );
    sh(
        &world.at("other"),
        "echo theirs > one; git commit -qam theirs",
    );
    world.runs(TWO, "git rebase -q side || true");
    world.runs(
        TWO,
        "echo both > one; git add one; GIT_EDITOR=true git rebase --continue",
    );
    for rebased in ["main", "main~1", "main~2"] {
        assert_eq!(world.makers(rebased), [ONE], "{rebased}");
    }
}

#[test]
fn of_overlapping_calls_each_commit_goes_to_the_session_whose_files_it_holds_or_to_both() {
    let world = World::new();
    world.runs(ONE, "echo one >> one; echo one >> three");
    world.runs(TWO, "echo two >> two; echo two >> three");
    let commits = "git commit -q";
    world.call(ONE, "PreToolUse", commits);
    world.call(TWO, "PreToolUse", commits);
    sh(
        &world.at("repo"),
        "git commit -qm ones one; git commit -qm twos two; git commit -qm both three",
    );
    world.call(TWO, "PostToolUse", commits);
    world.call(ONE, "PostToolUse", commits);
    assert_eq!(world.makers("HEAD~2"), [ONE]);
    assert_eq!(world.makers("HEAD~1"), [TWO]);
    assert_eq!(world.makers("HEAD"), [ONE, TWO]);
}

#[test]
fn a_commit_that_holds_a_file_another_session_changed_says_so_until_that_was_committed() {
    let world = World::new();
    world.runs(ONE, "echo one >> one; echo one >> three");
    world.runs(TWO, "echo two >> two; git commit -qam swept");
    let of = world.of("HEAD");
    assert_eq!(ids(&of["made_by"]), [TWO], "{of:#}");
    let holds = &of["holds_changes_of"][0];
    assert_eq!(holds["id"], ONE, "{of:#}");
    assert_eq!(holds["files"], json!(["one", "three"]));
    let told = world.told("repo");
    let says = "\n  Holds files that session session-one (claude-code) had changed: one, three\n";
    assert!(told.ends_with(says), "{told}");

    world.runs(TWO, "echo two >> one; git commit -qam own");
    assert_eq!(world.of("HEAD")["holds_changes_of"], json!([]));
}

#[test]
fn a_call_that_moved_no_head_starts_no_git_for_commits_and_one_before_it_starts_none_at_all() {
    let world = World::new();
    world.git_calls();
    world.call(ONE, "PreToolUse", "make");
    assert_eq!(world.git_calls(), [""; 0]);
    world.call(ONE, "PostToolUse", "make");
    let calls = world.git_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains(" status "), "{calls:?}");
}

#[test]
fn a_commit_made_by_hand_between_two_calls_is_not_the_next_calls() {
    let world = World::new();
    world.runs(ONE, "echo x >> one");
    sh(&world.at("repo"), "echo x >> two; git commit -qm hand two");
    world.runs(ONE, "git commit -qm own one");
    assert_eq!(world.of("HEAD~1")["known"], false);
    assert_eq!(world.makers("HEAD"), [ONE]);
}

#[test]
fn a_commit_in_another_work_tree_is_not_that_of_a_call_that_commits_in_its_own() {
    let world = World::new();
    let ships = "sh ../ship.sh";
    let commits = "git commit -qm b two";
    sh(&world.at("repo"), "echo b >> two");
    world.call_in("other", ONE, "PreToolUse", ships);
    world.call(TWO, "PreToolUse", commits);
    sh(
        &world.at("other"),
        "echo a >> one; git commit -qam shipped; echo a > new; git add new; git commit -qm more",
    );
    sh(&world.at("repo"), commits);
    world.call(TWO, "PostToolUse", commits);
    for shipped in ["side", "side~1"] {
        assert_eq!(world.makers(shipped), [ONE], "{shipped}");
    }
    world.call_in("other", ONE, "PostToolUse", ships);
    for (commit, by) in [("side", ONE), ("side~1", ONE), ("main", TWO)] {
        assert_eq!(world.makers(commit), [by], "{commit}");
    }
    assert_eq!(world.of("main")["made_by"][0]["perhaps"], false);
}

#[test]
fn a_script_that_commits_in_another_work_tree_is_named_beside_a_call_that_runs_there() {
    let world = World::new();
    let ships = "sh ship.sh";
    world.call_in("other", ONE, "PreToolUse", "make");
    world.call(TWO, "PreToolUse", ships);
    sh(
        &world.at("repo"),
        "git -C ../other commit -q --allow-empty -m shipped",
    );
    world.call(TWO, "PostToolUse", ships);
    assert_eq!(world.makers("side"), [ONE, TWO]);

    let commits = "git -C ../other commit -q --allow-empty -m asked";
    world.runs(TWO, commits);
    assert_eq!(world.makers("side"), [TWO]);
}

#[test]
fn a_call_that_begins_before_the_committing_one_ended_does_not_hide_whose_work_the_commit_holds() {
    let world = World::new();
    let commits = "git commit -qam swept";
    world.call(ONE, "PreToolUse", "make");
    sh(&world.at("repo"), "echo one >> one");
    a_second_later();
    world.call(TWO, "PreToolUse", commits);
    sh(&world.at("repo"), commits);
    world.call(THREE, "PreToolUse", "make");
    world.call(THREE, "PostToolUse", "make");
    world.call(TWO, "PostToolUse", commits);
    world.call(ONE, "PostToolUse", "make");
    let of = world.of("HEAD");
    assert_eq!(ids(&of["made_by"]), [ONE, TWO], "{of:#}");
    let holds = &of["holds_changes_of"][0];
    assert_eq!(holds["id"], ONE, "{of:#}");
    assert_eq!(holds["files"], json!(["one"]), "{of:#}");
}

#[test]
fn a_script_that_edits_and_commits_is_named_though_another_call_asks_for_a_commit_and_a_third_begins()
 {
    let world = World::new();
    world.call(ONE, "PreToolUse", "sh ship.sh");
    sh(&world.at("repo"), "echo a >> one");
    a_second_later();
    world.call(TWO, "PreToolUse", "git commit -qm b");
    sh(&world.at("repo"), "git commit -qam shipped");
    world.call(THREE, "PreToolUse", "make");
    world.call(TWO, "PostToolUse", "git commit -qm b");
    world.call(ONE, "PostToolUse", "sh ship.sh");
    assert_eq!(world.makers("HEAD"), [ONE, TWO]);
}

#[test]
fn a_units_commit_is_the_units_and_not_that_of_a_session_whose_call_ran_elsewhere() {
    let world = World::new();
    let sql = rusqlite::Connection::open(world.at("state/state.db")).unwrap();
    sql.execute_batch("INSERT INTO unit (id, title, state, attempt, created_at) VALUES (1, 'Fold', 'queued', 1, 0), (2, 'Bind', 'queued', 1, 0)")
        .unwrap();
    let handed_in = |unit: i64, tree: &str| {
        let made = format!(
            "cd {tree}; echo x > made; git add .; git commit -qm by-unit-{unit}; git rev-parse HEAD HEAD~1"
        );
        let made = sh(&world.at("repo"), &made);
        let (commit, base) = made.split_once('\n').unwrap();
        sql.execute(
            "INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks) VALUES (?1, 1, ?2, ?3, 0, '{}', '[]')",
            rusqlite::params![unit, commit, base],
        )
        .unwrap();
        commit.to_owned()
    };
    sh(
        &world.at("repo"),
        "git worktree add -q -b unit-1 ../state/work/unit-1-a1; git worktree add -q -b unit-2 ../state/work/unit-2-a1",
    );
    let commits = "git commit -q --allow-empty -m own";
    world.call(ONE, "PreToolUse", "make");
    world.call(TWO, "PreToolUse", commits);
    let stays = handed_in(1, "../state/work/unit-1-a1");
    let goes = handed_in(2, "../state/work/unit-2-a1");
    sh(
        &world.at("repo"),
        "git worktree remove ../state/work/unit-2-a1",
    );
    sh(&world.at("repo"), commits);
    world.call(TWO, "PostToolUse", commits);
    world.call(ONE, "PostToolUse", "make");
    for (commit, unit) in [(&stays, 1), (&goes, 2)] {
        let of = world.of(commit);
        assert_eq!(of["units"][0]["id"], unit, "{of:#}");
        for nobodys in ["made_by", "wrote_a_file_as_it_holds_it", "rebased_by"] {
            assert_eq!(of[nobodys], json!([]), "{of:#}");
        }
    }
    sh(&world.at("repo"), "git switch -q --detach unit-2");
    let told = world.told("repo");
    assert!(told.ends_with("\n  By unit 2 \"Bind\"\n"), "{told}");
    assert_eq!(world.makers("main"), [TWO]);

    let there = "git commit -q --allow-empty -m by-hand";
    let tree = "state/work/unit-1-a1";
    world.call_in(tree, ONE, "PreToolUse", there);
    sh(&world.at(tree), there);
    world.call_in(tree, ONE, "PostToolUse", there);
    assert_eq!(world.makers("unit-1"), [ONE]);
}
