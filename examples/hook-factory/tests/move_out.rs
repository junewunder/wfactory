#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

use support::HOLDS_THE_DIGEST_OF_THE_FACTORY;

const ONE: &str = "session-one";
const TWO: &str = "session-two";
const BRANCH: &str = "moved-out-sessiont";
const SWEEPS_AT_ONCE: usize = 3;
const KILLED: Option<i32> = None;
const GIT_THAT_MAY_KILL_ITS_PARENT: &str = r#"#!/bin/sh
echo "$*" >> "$GIT_CALLS"
nth=$(wc -l < "$GIT_CALLS")
note_the_disk() {
    if [ -z "$DISKS" ]; then return; fi
    sum=$(cd "$WORLD" && tar cf - --exclude='*.db*' repo* state | cksum)
    echo "$1 $((nth)) $sum" >> "$DISKS"
}
note_the_disk KILL_BEFORE
if [ "$nth" -eq "${KILL_BEFORE:-0}" ]; then kill -9 $PPID; exit 1; fi
"$REAL_GIT" "$@"
code=$?
note_the_disk KILL_AFTER
if [ "$nth" -eq "${KILL_AFTER:-0}" ]; then kill -9 $PPID; fi
case "$*" in *"${KILL_AFTER_CALL:-no such call}"*) kill -9 $PPID ;; esac
exit $code
"#;
const FILES: &str = "git init -q -b main
printf 'ignored/\n' > .gitignore
mkdir sub gone
for f in one two three four sub/five sub/six gone/seven; do echo first > $f; done
git add .
git commit -qm first
mkdir ignored
echo built > ignored/out";
const CHANGES_OF_ONE: &str = "echo of-one >> one
echo of-one > sub/new-of-one
rm sub/six
echo staged-by-one >> three
git add three
echo and-more >> three";
const CHANGES_OF_TWO: &str = "echo of-two >> two
chmod 755 four
rm -r gone
mkdir -p new/folder
printf 'no newline' > new/folder/file
chmod 700 new/folder/file
ln -s ../one new/link
echo of-two > ignored/of-two";
const MOVED: [&str; 5] = ["four", "gone/seven", "new/folder/file", "new/link", "two"];

struct World {
    dir: tempfile::TempDir,
}

type Seen = BTreeMap<PathBuf, (Vec<u8>, u32, u64, i64)>;

fn sh(folder: &Path, script: &str) -> String {
    let ran = named(command_in_world("sh", folder).args(["-ec", script]))
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{script}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap()
}

fn named(command: &mut Command) -> &mut Command {
    command
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", "a")
        .env("GIT_COMMITTER_EMAIL", "a@example.com")
}

fn seen_in(top: &Path) -> Seen {
    let mut seen = Seen::new();
    let mut folders = vec![top.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in folder.read_dir().unwrap() {
            let path = entry.unwrap().path();
            let there = path.symlink_metadata().unwrap();
            if path.file_name().unwrap() == ".git" {
                continue;
            }
            if there.is_dir() {
                folders.push(path);
                continue;
            }
            let content = if there.is_symlink() {
                let to = std::fs::read_link(&path).unwrap();
                to.into_os_string().into_encoded_bytes()
            } else {
                std::fs::read(&path).unwrap()
            };
            let place = path.strip_prefix(top).unwrap().to_path_buf();
            let modified = there.mtime() * 1_000_000_000 + there.mtime_nsec();
            seen.insert(place, (content, there.mode(), there.ino(), modified));
        }
    }
    seen
}

fn contents(seen: &Seen) -> BTreeMap<PathBuf, (Vec<u8>, u32)> {
    seen.iter()
        .map(|(path, (content, mode, ..))| (path.clone(), (content.clone(), *mode)))
        .collect()
}

fn text(output: &Output) -> String {
    let said = [output.stdout.as_slice(), output.stderr.as_slice()].concat();
    String::from_utf8(said).unwrap()
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        sh(&world.repo(), FILES);
        world
    }

    fn mixed() -> World {
        let world = World::new();
        world.starts(ONE);
        world.starts(TWO);
        world.runs(ONE, CHANGES_OF_ONE);
        world.runs(TWO, CHANGES_OF_TWO);
        world
    }

    fn keep_a_copy(&self) {
        sh(&self.folder(""), "mkdir kept; cp -a repo state kept");
    }

    fn put_the_copy_back(&self) {
        sh(
            &self.folder(""),
            "rm -rf repo repo-moved-out* state git-calls; cp -a kept/repo kept/state .",
        );
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.folder("repo")
    }

    fn moved(&self) -> PathBuf {
        self.folder(&format!("repo-{BRANCH}"))
    }

    fn index(&self) -> Vec<u8> {
        std::fs::read(self.repo().join(".git/index")).unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        named(&mut command)
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.folder(""))
            .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_THE_FACTORY)
            .env("WF_STATE_DIR", self.folder("state"))
            .env("HOOK_TOGETHER", "1")
            .env("HOOK_HANDLERS", "looks-first")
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

    fn hears(&self, session: &str, event: &str, fields: &Value) -> String {
        let mut input =
            json!({"session_id": session, "cwd": self.repo(), "hook_event_name": event});
        let more = fields.as_object().unwrap().clone();
        input.as_object_mut().unwrap().extend(more);
        let mut child = self.command(&["hook", "claude-code"]).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn starts(&self, session: &str) {
        self.hears(session, "SessionStart", &json!({"source": "startup"}));
    }

    fn runs(&self, session: &str, script: &str) {
        let call = json!({"tool_name": "Bash", "tool_use_id": "only", "tool_input": {"command": "make it so"}, "tool_response": {}});
        self.hears(session, "PreToolUse", &call);
        sh(&self.repo(), script);
        self.hears(session, "PostToolUse", &call);
    }

    fn runs_in_the_other_tree(&self, script: &str) {
        let other = self.folder("other");
        let call = json!({"cwd": other, "tool_name": "Bash", "tool_use_id": "other", "tool_input": {"command": "make it so"}, "tool_response": {}});
        self.hears(TWO, "PreToolUse", &call);
        sh(&other, script);
        self.hears(TWO, "PostToolUse", &call);
    }

    fn cursor_hears(&self, event: &str) -> String {
        let input = json!({
            "conversation_id": TWO, "cursor_version": "1.7.2", "cwd": self.repo(), "hook_event_name": event,
            "tool_name": "Shell", "tool_use_id": "only", "tool_input": {"command": "make it so"}, "tool_output": "{}",
        });
        let mut child = self.command(&["hook", "cursor"]).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn refuses_to_move(&self, why: &str, before: &Seen) {
        let refused = self.moves_out(&[]);
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        assert!(text(&refused).contains(why), "{}", text(&refused));
        assert_eq!(&seen_in(&self.repo()), before);
    }

    fn told_at_a_read(&self, session: &str, subagent: Option<&str>) -> String {
        let call = json!({"tool_name": "Read", "tool_use_id": "r", "agent_id": subagent, "tool_input": {"file_path": self.repo().join("one")}});
        self.hears(session, "PreToolUse", &call)
    }

    fn move_out(&self, more: &[&str]) -> Command {
        let mut command = self.command(&[&["sessions", "move-out", TWO], more].concat());
        command.stdin(Stdio::null());
        command
    }

    fn moves_out(&self, more: &[&str]) -> Output {
        self.move_out(more).output().unwrap()
    }

    fn moves_out_with_the_git_that_may_kill(&self, set: &[(&str, &str)]) -> Output {
        let path = std::env::var("PATH").unwrap();
        let real_git = std::env::split_paths(&path)
            .map(|folder| folder.join("git"))
            .find(|git| git.is_file())
            .unwrap();
        os::write_program(self.folder("bin/git"), GIT_THAT_MAY_KILL_ITS_PARENT).unwrap();
        self.move_out(&[])
            .env("PATH", format!("{}:{path}", self.folder("bin").display()))
            .env("REAL_GIT", real_git)
            .env("GIT_CALLS", self.folder("git-calls"))
            .envs(set.iter().copied())
            .output()
            .unwrap()
    }

    fn moments_with_a_disk_of_their_own(&self) -> Vec<(String, String)> {
        let disks = self.folder("disks");
        let whole = self.moves_out_with_the_git_that_may_kill(&[
            ("DISKS", disks.to_str().unwrap()),
            ("WORLD", self.folder("").to_str().unwrap()),
        ]);
        assert!(whole.status.success(), "{whole:?}");
        let noted = std::fs::read_to_string(&disks).unwrap();
        let mut moments: Vec<(&str, &str, &str)> = noted
            .lines()
            .map(|line| {
                let (variable, rest) = line.split_once(' ').unwrap();
                let (nth, disk) = rest.split_once(' ').unwrap();
                (variable, nth, disk)
            })
            .collect();
        moments.dedup_by_key(|(.., disk)| *disk);
        moments
            .into_iter()
            .map(|(variable, nth, _)| (variable.to_owned(), nth.to_owned()))
            .collect()
    }

    fn changed_in_the_new_tree(&self) -> String {
        sh(
            &self.moved(),
            "git diff-tree -r --no-commit-id --no-renames --name-status HEAD; git status --porcelain --untracked-files=all; git rev-list --count main..HEAD",
        )
    }

    fn is_wholly_moved(&self, before: &Seen, index: &[u8]) {
        let after = seen_in(&self.repo());
        let is_moved = |path: &Path| MOVED.iter().any(|moved| Path::new(moved) == path);
        let of_others = |seen: &Seen| -> Seen {
            let others = seen.iter().filter(|(path, _)| !is_moved(path));
            others
                .map(|(path, seen)| (path.clone(), seen.clone()))
                .collect()
        };
        assert_eq!(of_others(&after), of_others(before));
        assert_eq!(self.index(), index);
        assert!(!self.repo().join("new").exists());
        let status = "MM three\n D sub/six\n M one\n?? sub/new-of-one\n";
        let mut listed: Vec<String> = sh(
            &self.repo(),
            "git --no-optional-locks status --porcelain --untracked-files=all",
        )
        .lines()
        .map(str::to_owned)
        .collect();
        let mut wanted: Vec<String> = status.lines().map(str::to_owned).collect();
        listed.sort();
        wanted.sort();
        assert_eq!(listed, wanted);

        assert_eq!(
            self.changed_in_the_new_tree(),
            "M\tfour\nD\tgone/seven\nA\tnew/folder/file\nA\tnew/link\nM\ttwo\n1\n"
        );
        let there = contents(&seen_in(&self.moved()));
        let before = contents(before);
        for moved in MOVED {
            let path = Path::new(moved);
            assert_eq!(there.get(path), before.get(path), "{moved}");
        }
        for of_one in ["one", "three", "sub/six"] {
            assert_eq!(there[Path::new(of_one)].0, b"first\n", "{of_one}");
        }
        assert!(!there.contains_key(Path::new("sub/new-of-one")));
        assert!(!there.contains_key(Path::new("ignored/of-two")));
        assert_eq!(
            sh(
                &self.repo(),
                "git branch --list 'moved-out*' | wc -l; git worktree list | wc -l"
            ),
            "1\n2\n"
        );
    }
}

#[test]
fn one_sessions_changes_move_and_the_others_files_and_index_are_not_written() {
    let world = World::mixed();
    let (before, index) = (seen_in(&world.repo()), world.index());

    let dry = world.moves_out(&["--dry-run"]);
    assert!(dry.status.success(), "{dry:?}");
    for moved in MOVED {
        assert!(
            text(&dry).contains(&format!("  {moved}\n"))
                || text(&dry).ends_with(&format!("  {moved}\n")),
            "{}",
            text(&dry)
        );
    }
    assert_eq!(seen_in(&world.repo()), before);
    assert!(!world.moved().exists());

    let done = world.moves_out(&["--json"]);
    assert!(done.status.success(), "{done:?}");
    let done: Value = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(
        done,
        json!({"session": TWO, "path": world.moved(), "branch": BRANCH, "moved": MOVED, "stayed": []})
    );
    world.is_wholly_moved(&before, &index);
    let mode = |path: &str| {
        let there = world.moved().join(path).metadata().unwrap();
        there.permissions().mode() & 0o777
    };
    assert_eq!(mode("new/folder/file"), 0o700);

    let again = world.moves_out(&[]);
    assert_eq!(again.status.code(), Some(1), "{again:?}");
    assert!(text(&again).contains("nothing to move"), "{again:?}");
}

#[test]
fn a_file_added_to_the_other_sessions_untracked_folder_moves_alone() {
    let world = World::new();
    world.starts(ONE);
    world.runs(ONE, "mkdir new; echo one > new/of-one");
    world.starts(TWO);
    let before = seen_in(&world.repo());
    let index = world.index();
    world.runs(TWO, "echo two > new/of-two");
    world.hears(TWO, "SessionStart", &json!({"source": "resume"}));

    let dry = world.moves_out(&["--dry-run", "--json"]);
    let plan: Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(plan["moved"], json!(["new/of-two"]), "{dry:?}");
    assert_eq!(plan["stayed"], json!([]));
    let done = world.moves_out(&[]);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(seen_in(&world.repo()), before);
    assert_eq!(world.index(), index);
    assert_eq!(world.changed_in_the_new_tree(), "A\tnew/of-two\n1\n");
    assert_eq!(sh(&world.moved(), "cat new/of-two"), "two\n");
}

#[test]
fn replacing_an_untracked_file_does_not_make_it_the_sessions_own() {
    let world = World::new();
    sh(
        &world.repo(),
        "mkdir new; echo before > new/draft; echo new/hidden >> .git/info/exclude; echo before > new/hidden",
    );
    world.starts(TWO);
    world.runs(TWO, "echo two > new/of-two; rm .git/info/exclude; for f in draft hidden; do echo replacement > tmp; mv tmp new/$f; done");
    let before = seen_in(&world.repo());
    world.refuses_to_move("  new/draft:", &before);
    let done = world.moves_out(&["--leave-shared"]);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(world.changed_in_the_new_tree(), "A\tnew/of-two\n1\n");
    assert_eq!(
        sh(&world.repo(), "cat new/draft new/hidden"),
        "replacement\nreplacement\n"
    );
}

#[test]
fn a_later_look_cannot_replace_the_forgotten_list_of_files_at_the_start() {
    let world = World::new();
    sh(&world.repo(), "mkdir new; echo before > new/draft");
    world.starts(TWO);
    let forgot = world
        .command(&["--json", "forget-note", TWO])
        .output()
        .unwrap();
    assert_eq!(text(&forgot).trim(), "true");
    world.hears(TWO, "SessionStart", &json!({"source": "resume"}));
    world.runs(TWO, "echo two > new/of-two");
    world.refuses_to_move(
        "  new/of-two: it is not known whether it was already changed when the session began",
        &seen_in(&world.repo()),
    );
}

#[test]
fn a_session_and_its_subagents_are_told_the_new_folder_once_at_their_next_call() {
    let world = World::mixed();
    assert_eq!(world.told_at_a_read(TWO, None), "");
    assert!(world.moves_out(&[]).status.success());
    assert_eq!(world.told_at_a_read(ONE, None), "");
    for who in [Some("helper"), None] {
        let told = world.told_at_a_read(TWO, who);
        assert!(told.contains(world.moved().to_str().unwrap()), "{told}");
        assert!(told.contains(BRANCH), "{told}");
        assert_eq!(world.told_at_a_read(TWO, who), "", "{who:?}");
    }
}

#[test]
fn what_was_moved_is_no_change_of_whoever_calls_next_and_is_noted_in_the_new_tree() {
    let world = World::mixed();
    let call = json!({"tool_name": "Bash", "tool_use_id": "long", "tool_input": {"command": "make"}, "tool_response": {}});
    world.hears(ONE, "PreToolUse", &call);
    assert!(world.moves_out(&[]).status.success());
    world.hears(ONE, "PostToolUse", &call);
    let changed = |session: &str| -> Vec<(String, String)> {
        let output = world
            .command(&["--json", "note", session])
            .output()
            .unwrap();
        let note: Value = serde_json::from_slice(&output.stdout).unwrap();
        let changed = note["changed"].as_array().unwrap().iter();
        let mut changed: Vec<(String, String)> = changed
            .map(|changed| {
                let text = |field: &str| changed[field].as_str().unwrap().to_owned();
                (text("path"), text("work_tree"))
            })
            .collect();
        changed.sort();
        changed
    };
    let of_one: Vec<String> = changed(ONE).into_iter().map(|(path, _)| path).collect();
    assert_eq!(of_one, ["one", "sub/new-of-one", "sub/six", "three"]);
    let moved = world.moved().display().to_string();
    assert_eq!(
        changed(TWO),
        MOVED.map(|path| (path.to_owned(), moved.clone()))
    );
    world.runs(ONE, "echo of-one > two");
    let other = world
        .command(&["sessions", "move-out", ONE])
        .output()
        .unwrap();
    assert!(!text(&other).contains("two:"), "{other:?}");
}

#[test]
fn a_file_both_changed_stops_the_move_and_stays_only_when_told_to() {
    let world = World::mixed();
    world.runs(ONE, "echo of-one >> shared; echo of-one >> sub/five");
    world.runs(TWO, "echo of-two >> shared; echo of-two >> sub/five");
    let (before, index) = (seen_in(&world.repo()), world.index());
    let refused = world.moves_out(&[]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    for shared in ["shared", "sub/five"] {
        let line = format!("  {shared}: {ONE} changed it too\n");
        assert!(text(&refused).contains(&line), "{}", text(&refused));
    }
    assert_eq!(seen_in(&world.repo()), before);
    assert_eq!(world.index(), index);
    assert!(!world.moved().exists());
    assert_eq!(sh(&world.repo(), "git branch --list 'moved-out*'"), "");

    let done = world.moves_out(&["--leave-shared"]);
    assert!(done.status.success(), "{done:?}");
    let after = seen_in(&world.repo());
    for shared in ["shared", "sub/five", "one", "three"] {
        let shared = Path::new(shared);
        assert_eq!(after[shared], before[shared], "{}", shared.display());
    }
    assert!(!world.moved().join("shared").exists());
    assert_eq!(after[Path::new("two")].0, b"first\n");
    let told = world.told_at_a_read(TWO, None);
    assert!(told.contains("shared, sub/five"), "{told}");
}

#[test]
fn a_file_that_holds_more_than_the_sessions_own_changes_stays() {
    let world = World::new();
    sh(&world.repo(), "echo before >> one");
    world.starts(TWO);
    world.runs(
        TWO,
        "for f in one two three four; do echo of-two >> $f; done; git add three; echo later >> three",
    );
    sh(&world.repo(), "echo by-hand >> two");
    let refused = text(&world.moves_out(&[]));
    for stays in [
        "  one: it was already changed when the session began\n",
        "  two: it was changed again, and by none of the session's calls\n",
        "  three: what is staged of it is not what it holds\n",
    ] {
        assert!(refused.contains(stays), "{refused}");
    }
    assert!(!refused.contains("four:"), "{refused}");
}

#[test]
fn a_file_the_other_session_committed_before_is_not_shared() {
    let world = World::new();
    world.starts(ONE);
    world.starts(TWO);
    world.runs(
        ONE,
        "echo of-one >> one; echo of-one >> two; chmod 755 four; git commit -qam of-one",
    );
    world.runs(
        TWO,
        "echo of-two >> one; chmod 755 two; echo of-two >> four",
    );
    let done = world.moves_out(&[]);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(sh(&world.repo(), "git status --porcelain"), "");
}

#[test]
fn what_the_session_staged_is_staged_no_more_and_what_the_other_staged_still_is() {
    let world = World::mixed();
    sh(
        &world.repo(),
        "git add two gone new/link; git add -N new/folder/file",
    );
    let done = world.moves_out(&[]);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(
        sh(&world.repo(), "git diff --cached --name-status"),
        "M\tthree\n"
    );
    assert_eq!(
        sh(&world.repo(), "git show :three; git ls-files new"),
        "first\nstaged-by-one\n"
    );
    assert_eq!(
        world.changed_in_the_new_tree(),
        "M\tfour\nD\tgone/seven\nA\tnew/folder/file\nA\tnew/link\nM\ttwo\n1\n"
    );
}

#[test]
fn a_file_that_became_a_folder_and_a_folder_that_became_a_file_move() {
    let world = World::new();
    world.starts(TWO);
    world.runs(
        TWO,
        "rm one; mkdir one; echo inside > one/inside; rm -r gone; echo file > gone",
    );
    let done = world.moves_out(&[]);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(
        sh(&world.repo(), "git status --porcelain; cat one gone/seven"),
        "first\nfirst\n"
    );
    assert_eq!(sh(&world.moved(), "cat one/inside gone"), "inside\nfile\n");
}

#[test]
fn a_file_the_new_tree_cannot_hold_as_it_is_takes_the_whole_move_back() {
    let world = World::new();
    sh(&world.repo(), "git config core.autocrlf input");
    world.starts(TWO);
    world.runs(TWO, "printf 'of-two\\r\\n' > two; echo of-two > one");
    let before = seen_in(&world.repo());
    let refused = world.moves_out(&[]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(
        text(&refused).contains("two is not what it was in the shared checkout"),
        "{refused:?}"
    );
    assert_eq!(seen_in(&world.repo()), before);
    assert!(!world.moved().exists());
    assert_eq!(sh(&world.repo(), "git branch --list 'moved-out*'"), "");
    assert_eq!(world.told_at_a_read(TWO, None), "");
}

#[test]
fn a_move_nobody_was_told_of_goes_with_the_note_of_its_session() {
    let world = World::mixed();
    assert!(world.moves_out(&[]).status.success());
    let kept = world.folder(&format!("state/together/moves/claude-code.{TWO}.json"));
    assert!(kept.exists());
    let forgot = world.command(&["forget-note", TWO]).output().unwrap();
    assert!(forgot.status.success(), "{forgot:?}");
    assert!(!kept.exists());
    assert_eq!(world.told_at_a_read(TWO, None), "");
}

fn killed_at(world: &World, variable: &str, at: &str) {
    let killed = world.moves_out_with_the_git_that_may_kill(&[(variable, at)]);
    assert_eq!(killed.status.code(), KILLED, "{variable} {at}: {killed:?}");
}

#[test]
fn killed_at_any_step_nothing_is_lost_and_a_second_run_finishes() {
    let kills = World::mixed().moments_with_a_disk_of_their_own();
    assert!(kills.len() >= 10, "{kills:?}");
    std::thread::scope(|scope| {
        for some in kills.chunks(kills.len().div_ceil(SWEEPS_AT_ONCE)) {
            scope.spawn(move || {
                let world = World::mixed();
                world.keep_a_copy();
                for (variable, nth) in some {
                    world.put_the_copy_back();
                    a_second_run_finishes(&world, variable, nth);
                }
            });
        }
    });
}

fn a_second_run_finishes(world: &World, variable: &str, nth: &str) {
    let (before, index) = (seen_in(&world.repo()), world.index());
    killed_at(world, variable, nth);
    let now = contents(&seen_in(&world.repo()));
    let had = contents(&before);
    let differs = |moved: &&str| now.get(Path::new(moved)) != had.get(Path::new(moved));
    let restored: Vec<&str> = MOVED.into_iter().filter(differs).collect();
    if !restored.is_empty() {
        let kept = sh(
            &world.repo(),
            &format!("git ls-tree -r --name-only {BRANCH}"),
        );
        for moved in restored {
            let was_deleted = moved == "gone/seven";
            assert_ne!(
                kept.lines().any(|kept| kept == moved),
                was_deleted,
                "{moved}"
            );
        }
    }
    let again = world.moves_out(&[]);
    assert!(again.status.success(), "{variable} {nth}: {again:?}");
    assert!(
        text(&again).contains(world.moved().to_str().unwrap()),
        "{again:?}"
    );
    world.is_wholly_moved(&before, &index);
}

#[test]
fn stopped_half_way_through_the_restore_a_second_run_restores_the_rest() {
    let world = World::mixed();
    let (before, index) = (seen_in(&world.repo()), world.index());
    killed_at(&world, "KILL_AFTER_CALL", "checkout-index");
    sh(
        &world.repo(),
        "rm new/link; echo first > two; test -d .wf-move-out",
    );
    assert!(world.moves_out(&[]).status.success());
    world.is_wholly_moved(&before, &index);
}

#[test]
fn a_file_changed_between_the_commit_and_the_restore_is_left_and_named() {
    let world = World::mixed();
    killed_at(&world, "KILL_AFTER_CALL", "worktree add");
    sh(&world.repo(), "echo and-more >> two");
    let again = world.moves_out(&[]);
    assert!(again.status.success(), "{again:?}");
    assert!(
        text(&again).contains("  two: it was changed while it was being moved"),
        "{}",
        text(&again)
    );
    assert_eq!(sh(&world.repo(), "cat two"), "first\nof-two\nand-more\n");
    assert_eq!(sh(&world.moved(), "cat two"), "first\nof-two\n");
    assert!(!world.repo().join("new").exists());
}

#[test]
fn a_file_whose_mode_one_session_changed_and_whose_text_the_other_did_is_shared() {
    let world = World::new();
    world.starts(ONE);
    world.starts(TWO);
    world.runs(ONE, "chmod 755 four");
    world.runs(TWO, "echo of-two >> four; chmod 755 sub/five");
    world.runs(ONE, "echo of-one >> sub/five");
    let before = seen_in(&world.repo());
    let why = format!("  four: {ONE} changed it too\n  sub/five: {ONE} changed it too\n");
    world.refuses_to_move(&why, &before);
}

#[test]
fn a_file_of_a_session_whose_beginning_was_not_seen_stays() {
    let world = World::new();
    sh(&world.repo(), "echo by-hand >> one");
    world.runs(TWO, "echo of-two >> one");
    let before = seen_in(&world.repo());
    let why = "  one: it is not known whether it was already changed when the session began\n";
    world.refuses_to_move(why, &before);
    let left = world.moves_out(&["--leave-shared"]);
    assert!(text(&left).contains("nothing to move"), "{left:?}");
    assert_eq!(seen_in(&world.repo()), before);
}

#[test]
fn an_app_that_lets_an_agent_hear_nothing_before_a_call_tells_it_after_the_call() {
    let world = World::new();
    world.cursor_hears("sessionStart");
    world.cursor_hears("preToolUse");
    sh(&world.repo(), "echo of-two >> two");
    world.cursor_hears("postToolUse");
    let done = world.moves_out(&[]);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(world.cursor_hears("preToolUse"), "");
    let told = world.cursor_hears("postToolUse");
    assert!(told.contains(world.moved().to_str().unwrap()), "{told}");
    assert_eq!(world.cursor_hears("postToolUse"), "");
}

#[test]
fn a_session_moved_twice_before_its_next_call_is_told_of_both_folders() {
    let world = World::new();
    sh(&world.repo(), "git worktree add -q ../other");
    world.starts(TWO);
    world.runs(TWO, "echo of-two >> two");
    world.runs_in_the_other_tree("printf 'of-two\\r\\n' > one");
    assert!(world.moves_out(&[]).status.success());

    let moves_the_other = || {
        let mut command = world.move_out(&[]);
        command.current_dir(world.folder("other")).output().unwrap()
    };
    sh(&world.repo(), "git config core.autocrlf input");
    let given_up = moves_the_other();
    assert!(
        text(&given_up).contains("one is not what it was"),
        "{given_up:?}"
    );
    sh(&world.repo(), "git config --unset core.autocrlf");
    let done = moves_the_other();
    assert!(done.status.success(), "{done:?}");

    let told = world.told_at_a_read(TWO, None);
    for folder in [world.moved(), world.folder(&format!("other-{BRANCH}-2"))] {
        let named = format!("{}. Go on there", folder.display());
        assert!(folder.is_dir() && told.contains(&named), "{told}");
    }
    assert_eq!(world.told_at_a_read(TWO, None), "");
}

#[test]
fn a_branch_and_tree_gone_after_a_kill_are_made_again_before_anything_is_restored() {
    let world = World::mixed();
    world.keep_a_copy();
    for killed_after in ["worktree add", "checkout-index"] {
        world.put_the_copy_back();
        let (before, index) = (seen_in(&world.repo()), world.index());
        killed_at(&world, "KILL_AFTER_CALL", killed_after);
        let here = seen_in(&world.repo());
        if killed_after == "checkout-index" {
            std::fs::remove_dir_all(world.moved()).unwrap();
            sh(&world.repo(), "git config core.autocrlf true");
            world.refuses_to_move("its new work tree was gone", &here);
            world.refuses_to_move("its new work tree was gone", &here);
            sh(
                &world.repo(),
                &format!(
                    "git config --unset core.autocrlf; git rev-parse --verify {BRANCH}; git worktree add -q {} {BRANCH}",
                    world.moved().display()
                ),
            );
        }
        sh(
            &world.repo(),
            &format!(
                "git worktree remove --force {}; git branch -f {BRANCH} main",
                world.moved().display()
            ),
        );
        world.refuses_to_move(&format!("the branch {BRANCH} now points at"), &here);
        sh(&world.repo(), &format!("git branch -D {BRANCH}"));
        let done = world.moves_out(&[]);
        assert!(done.status.success(), "{killed_after}: {done:?}");
        world.is_wholly_moved(&before, &index);
    }
}

#[test]
fn killed_while_a_move_is_taken_back_the_next_run_goes_on_from_there() {
    let world = World::new();
    sh(&world.repo(), "git config core.autocrlf input");
    world.starts(TWO);
    world.runs(TWO, "printf 'of-two\\r\\n' > two; echo of-two > one");
    let before = seen_in(&world.repo());
    killed_at(&world, "KILL_AFTER_CALL", "update-ref -d");
    assert_eq!(sh(&world.repo(), "git branch --list 'moved-out*'"), "");
    world.refuses_to_move("two is not what it was in the shared checkout", &before);
    assert_eq!(sh(&world.repo(), "git branch --list 'moved-out*'"), "");
    assert!(!world.moved().exists());
    sh(&world.repo(), "git config --unset core.autocrlf");
    let done = world.moves_out(&[]);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(sh(&world.moved(), "cat two one"), "of-two\r\nof-two\n");
}
