#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use serde_json::{Value, json};
use test_services::command_in_world;

const ONE: &str = "0a1b2c3d-0000-4000-8000-000000000001";
const TWO: &str = "0a1b2c3d-0000-4000-8000-000000000002";
const CHAT: &str = "0a1b2c3d-0000-4000-8000-0000000000c1";
const ONLY_HERE: &str = "in no commit, these exist only here, in ";

struct World(tempfile::TempDir);

impl World {
    fn new() -> World {
        let world = World(tempfile::tempdir().unwrap());
        for folder in ["repo", "scratch", "elsewhere", "config/projects/a-project"] {
            std::fs::create_dir_all(world.at(folder)).unwrap();
        }
        world.sh(
            "repo",
            "git init -q -b main; mkdir src; for f in one two src/a; do echo first > $f; done; echo '*.log' > .gitignore; git add .; git commit -qm 'Fold the paper'; git init -q --bare ../origin.git; git remote add origin ../origin.git; git push -q origin main",
        );
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(name)
    }

    fn sh(&self, folder: &str, script: &str) -> String {
        let ran = command_in_world("sh", self.0.path())
            .args(["-ec", script])
            .current_dir(self.at(folder))
            .env("GIT_AUTHOR_NAME", "a")
            .env("GIT_AUTHOR_EMAIL", "a@example.com")
            .env("GIT_COMMITTER_NAME", "a")
            .env("GIT_COMMITTER_EMAIL", "a@example.com")
            .output()
            .unwrap();
        assert!(ran.status.success(), "{script}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn now(&self) -> String {
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(self.at("clock"), "").unwrap();
        let written = self.at("clock").metadata().unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(30));
        wf::Timestamp::try_from(written).unwrap().to_string()
    }

    fn line(&self, session: &str, folder: &str, kind: &str, fields: &Value) {
        let mut line = json!({
            "type": kind, "uuid": "a-line", "sessionId": session, "timestamp": self.now(),
            "isSidechain": false, "entrypoint": "cli", "cwd": self.at(folder),
        });
        let fields = fields.as_object().unwrap().clone();
        line.as_object_mut().unwrap().extend(fields);
        let transcript = self.transcript(session);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(transcript)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }

    fn transcript(&self, session: &str) -> PathBuf {
        self.at("config/projects/a-project")
            .join(format!("{session}.jsonl"))
    }

    fn types(&self, session: &str, text: &str) {
        self.line(
            session,
            "repo",
            "user",
            &json!({"message": {"content": text}}),
        );
    }

    fn calls(&self, folder: &str, tool: &str, input: &Value, during: impl FnOnce()) {
        let call = json!({"type": "tool_use", "id": "a-call", "name": tool, "input": input});
        let called = json!({"message": {"id": "r", "stop_reason": "tool_use", "content": [call]}});
        self.line(ONE, folder, "assistant", &called);
        during();
        let result = json!({"type": "tool_result", "tool_use_id": "a-call", "content": "out", "is_error": false});
        self.line(
            ONE,
            folder,
            "user",
            &json!({"message": {"content": [result]}, "toolUseResult": {"stdout": "out", "interrupted": false}}),
        );
    }

    fn says_it_ran(&self, folder: &str, command: &str) {
        self.calls(folder, "Bash", &json!({"command": command}), || {});
    }

    fn runs(&self, folder: &str, command: &str) {
        self.calls(folder, "Bash", &json!({"command": command}), || {
            self.sh(folder, command);
        });
    }

    fn edits(&self, folder: &str, file: &str, content: &str) {
        let path = self.at(folder).join(file);
        self.calls(folder, "Edit", &json!({"file_path": path}), || {
            std::fs::write(&path, content).unwrap();
        });
    }

    fn sessions(&self, args: &[&str]) -> Output {
        support::hook_factory(&self.at(""))
            .arg("sessions")
            .args(args)
            .current_dir(self.at("repo"))
            .env("HOME", self.at(""))
            .env("CLAUDE_CONFIG_DIR", self.at("config"))
            .env("T3CODE_HOME", self.at("t3"))
            .env("HOOK_SCRIPTS", "1")
            .output()
            .unwrap()
    }

    fn said(&self, args: &[&str]) -> String {
        let output = self.sessions(args);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn handed_over(&self) -> String {
        let text = self.said(&["hand-over", ONE]);
        let words = text.split_whitespace().count();
        assert!(words <= recaps::MOST_WORDS, "{words} words: {text}");
        text
    }

    fn files_below(&self, folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        let mut waiting = vec![folder.to_path_buf()];
        while let Some(next) = waiting.pop() {
            for entry in std::fs::read_dir(next).unwrap() {
                let path = entry.unwrap().path();
                if path.file_name().unwrap() == ".git" {
                    continue;
                }
                match path.is_dir() {
                    true => waiting.push(path),
                    false => {
                        let below = path.strip_prefix(folder).unwrap().to_path_buf();
                        found.insert(below, std::fs::read(path).unwrap());
                    }
                }
            }
        }
        found
    }

    fn reached_by_following(&self, text: &str) -> BTreeMap<PathBuf, Vec<u8>> {
        let (_, command) = text.split_once("To get a copy: ").expect(text);
        let command = command.lines().next().unwrap();
        self.sh("elsewhere", command);
        let copy = self.sh("elsewhere", "echo work-at-*");
        let copy = self.at("elsewhere").join(copy);
        if let Some((_, rest)) = text.split_once(ONLY_HERE) {
            let from = Path::new(rest.split_once(". A copy").unwrap().0);
            let listed = rest
                .lines()
                .skip(1)
                .map_while(|line| line.strip_prefix("  - "));
            for file in listed {
                match file.strip_suffix(" (deleted)") {
                    Some(deleted) => std::fs::remove_file(copy.join(deleted)).unwrap(),
                    None => {
                        std::fs::create_dir_all(copy.join(file).parent().unwrap()).unwrap();
                        std::fs::copy(from.join(file), copy.join(file)).unwrap();
                    }
                }
            }
        }
        let reached = self.files_below(&copy);
        std::fs::remove_dir_all(copy).unwrap();
        reached
    }
}

#[track_caller]
fn has(text: &str, part: &str) {
    assert!(text.contains(part), "no {part:?} in:\n{text}");
}

#[test]
fn following_the_text_from_a_new_clone_reaches_the_same_files() {
    let world = World::new();
    world.types(ONE, "Fold the paper in three");
    world.runs(
        "repo",
        "echo second > one; git commit -qam 'Fold it again'; git push -q origin main",
    );
    let text = world.handed_over();
    has(&text, "- Fold the paper in three");
    has(&text, "That commit is on a remote");
    has(&text, "No file there is uncommitted");
    has(
        &text,
        &format!("git clone {}", world.at("origin.git").display()),
    );
    let reached = world.reached_by_following(&text);
    assert_eq!(reached, world.files_below(&world.at("repo")));
}

#[test]
fn files_in_no_commit_and_commits_on_no_remote_are_said_to_be_only_here() {
    for checkout in ["repo", "linked"] {
        let world = World::new();
        world.types(ONE, "Fold the paper in three");
        world.sh("repo", "git worktree add -q --detach ../linked");
        world.runs(
            checkout,
            "echo second > one; git commit -qam 'Fold it again'",
        );
        world.edits(checkout, "src/a", "third");
        world.edits(checkout, "src/new", "fourth");
        world.runs(checkout, "rm two");
        world.edits(checkout, "seen.log", "ignored");
        let text = world.handed_over();
        let folder = world.at(checkout);
        has(&text, "on no remote, only on this machine");
        has(&text, &format!("{ONLY_HERE}{}", folder.display()));
        has(&text, "ignored by git, so also only here");
        has(&text, "  - seen.log");
        let text = text.replace(" (not seen changed by this session)", "");
        let mut there = world.files_below(&folder);
        there.remove(Path::new("seen.log")).unwrap();
        assert_eq!(world.reached_by_following(&text), there, "{text}");
    }
}

#[test]
fn a_file_changed_after_a_check_passed_is_told_whoever_changed_it() {
    let changes: [(&str, &str); 5] = [
        ("echo later > one", "one"),
        ("echo later > one; git commit -qam later", "one"),
        ("touch -d 2001-01-01 one", "one"),
        ("rm src/a", "src/a"),
        ("git rm -q src/a; git commit -qm later", "src/a"),
    ];
    for (change, file) in changes {
        let world = World::new();
        world.types(ONE, "Fold it");
        world.says_it_ran("repo", "cargo test");
        assert!(world.sessions(&["write", ONE]).status.success());
        let stands = "cargo test: passed on the files as they are now";
        has(&world.handed_over(), stands);
        world.now();
        world.sh("repo", change);
        let recap = world.said(&["show", ONE]);
        has(&recap, "- cargo test: passed, and no change was seen since");
        let text = world.handed_over();
        let since = format!(
            "cargo test: passed, but not on the files as they are now: 1 file was written since ({file})"
        );
        has(&text, &since);
        has(
            &text,
            "1 check above did not pass on the files as they are now",
        );
        assert!(!text.contains(stands), "{change}: {text}");
    }
}

#[test]
fn a_file_written_by_the_command_that_checked_is_not_passed_over() {
    let world = World::new();
    world.calls(
        "repo",
        "Bash",
        &json!({"command": "./fold.sh && cargo test"}),
        || {
            world.sh("repo", "echo later > one");
        },
    );
    let text = world.handed_over();
    has(
        &text,
        "passed, but 1 file was written while its command ran (one)",
    );
}

#[test]
fn each_check_comes_with_a_command_that_needs_no_agent_app() {
    let world = World::new();
    world.calls(
        "repo",
        "mcp__wf__run_check",
        &json!({"check": "folds"}),
        || {},
    );
    let transcript = std::fs::read_to_string(world.transcript(ONE)).unwrap();
    let said = "the check folds passed. It ran 0s. Full output for job 3 is in /out.";
    std::fs::write(
        world.transcript(ONE),
        transcript.replace(r#""content":"out""#, &format!(r#""content":"{said}""#)),
    )
    .unwrap();
    let text = world.handed_over();
    has(&text, "folds: passed");
    has(&text, "Its command: sh folds.sh");
    has(
        &text,
        "lints: no run by the session was seen. Its command: sh lints.sh",
    );
    for of_an_app in ["mcp__", "run_check", "start_job", "Claude", "claude"] {
        assert!(!text.contains(of_an_app), "{of_an_app}: {text}");
    }
}

#[test]
fn a_file_outside_the_repository_is_named_with_a_warning() {
    let world = World::new();
    let scratch = world.at("scratch");
    for name in ["sheet.txt", "run.py", "read.txt", "unused.txt"] {
        std::fs::write(scratch.join(name), "x").unwrap();
    }
    world.types(ONE, &format!("Fold as in {}/sheet.txt.", scratch.display()));
    world.edits("scratch", "made.py", "x");
    world.edits("scratch", "gone.py", "x");
    std::fs::remove_file(scratch.join("gone.py")).unwrap();
    world.says_it_ran("repo", "python ../scratch/run.py one");
    world.calls(
        "repo",
        "Read",
        &json!({"file_path": scratch.join("read.txt")}),
        || {},
    );
    let text = world.handed_over();
    let (inside, warned) = text.split_once("Warning: ").expect(&text);
    has(warned, "may go away");
    for told in [
        "made.py (changed by the session)",
        "gone.py (changed by the session, already gone)",
        "sheet.txt (named by the person)",
        "run.py (used in a command)",
        "read.txt (read by the session)",
    ] {
        has(warned, &format!("  - {}/{told}", scratch.display()));
    }
    assert!(!text.contains("unused.txt"), "{text}");
    assert!(
        !warned.contains(&world.at("repo").display().to_string()),
        "{warned}"
    );
    has(inside, "Checkout ");
}

#[test]
fn a_link_of_an_app_is_followed_by_what_it_points_at() {
    let world = World::new();
    world.types(TWO, "Staple the paper");
    let store = world.at("t3/userdata/statev2.sqlite");
    std::fs::create_dir_all(store.parent().unwrap()).unwrap();
    let store = rusqlite::Connection::open(store).unwrap();
    store
        .execute_batch("CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT PRIMARY KEY, thread_id TEXT, owner_node_id TEXT, provider TEXT NOT NULL, last_run_ordinal INTEGER, updated_at TEXT NOT NULL, payload_json TEXT NOT NULL)")
        .unwrap();
    let payload = json!({"nativeThreadRef": {"nativeId": TWO}}).to_string();
    store
        .execute(
            "INSERT INTO orchestration_v2_projection_provider_threads VALUES ('a', ?1, NULL, 'claudeAgent', 1, '2026-01-01', ?2)",
            [CHAT, &payload],
        )
        .unwrap();
    let link = format!("[the stapling](t3-thread://host/{CHAT})");
    world.types(
        ONE,
        &format!("Go on from {link}, not https://claude.ai/chat/9"),
    );
    let points_at =
        format!("{link} [the session {TWO}, which was first asked: \"Staple the paper\"], not");
    let text = world.handed_over();
    has(&text, &points_at);
    has(
        &text,
        "https://claude.ai/chat/9 [a link that only its app opens; what it points at is not known on this machine]",
    );
    let note = world.said(&["hand-over", ONE, "--note", &format!("See {link}, not")]);
    assert_eq!(note.matches(&points_at).count(), 2, "{note}");
}

#[test]
fn a_very_long_session_and_a_note_stay_within_the_limit_and_keep_what_matters() {
    let world = World::new();
    let lines: Vec<String> = (0..40)
        .map(|nth| format!("echo x > made-{nth}; echo x > ../scratch/part-{nth}"))
        .collect();
    world.runs("repo", &lines.join("; "));
    for nth in 0..12 {
        world.types(
            ONE,
            &format!("{nth} asks {}", "to fold the paper ".repeat(60)),
        );
        world.says_it_ran("repo", &format!("cargo test -p part-{nth}"));
    }
    let note = "word ".repeat(recaps::MOST_WORDS_OF_A_NOTE);
    let text = world.said(&["hand-over", ONE, "--note", &note]);
    let words = text.split_whitespace().count();
    assert!(words <= recaps::MOST_WORDS, "{words} words: {text}");
    has(
        &text,
        &format!(
            "Note from whoever hands over, in their words and checked by nobody:\n{}",
            note.trim()
        ),
    );
    for part in [
        "- 0 asks to fold",
        "- 11 asks to fold",
        "more words)",
        "To get a copy: git clone",
        "- 40 uncommitted files: in no commit",
        "status --short -uall",
        "cargo test -p part-11: passed on the files",
        "Warning: these files are outside",
        "  - and ",
    ] {
        has(&text, part);
    }
    let refused = world.sessions(&["hand-over", ONE, "--note", &format!("{note} more")]);
    assert!(!refused.status.success());
    has(&String::from_utf8(refused.stderr).unwrap(), "shorten it");
}

#[test]
fn a_session_whose_transcript_is_gone_is_handed_over_from_its_recap_and_that_is_said() {
    let world = World::new();
    world.types(ONE, "Fold it");
    world.says_it_ran("repo", "cargo test");
    assert!(world.sessions(&["write", ONE]).status.success());
    std::fs::remove_file(world.transcript(ONE)).unwrap();
    let text = world.handed_over();
    has(&text, "Its transcript is gone.");
    has(&text, "- Fold it");
    has(
        &text,
        "cargo test: passed by then, and whether that holds for the files as they are now is not known",
    );
    has(&text, "Files outside the repository: not known");
    has(&text, "To get a copy: ");

    let unknown = world.sessions(&["hand-over", "nobody"]);
    assert!(!unknown.status.success());
    has(&String::from_utf8(unknown.stderr).unwrap(), "facts list");
}

#[test]
fn passwords_are_hidden_everywhere_and_the_commit_is_not() {
    let world = World::new();
    world.sh("repo", "echo .env >> .gitignore; git commit -qam ignore; echo API_KEY=quartz-verbena-81723 > .env; git remote set-url origin https://me:quartz-verbena-81723@example.com/r.git");
    world.types(ONE, "sign in with quartz-verbena-81723");
    world.edits("repo", "quartz-verbena-81723", "x");
    world.says_it_ran("repo", "cargo test --key quartz-verbena-81723");
    let text = world.said(&["hand-over", ONE, "--note", "it is quartz-verbena-81723"]);
    assert!(!text.contains("quartz"), "{text}");
    has(&text, "sign in with (hidden)");
    has(&text, &world.sh("repo", "git rev-parse HEAD"));
}
