#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use facts::NamedChecks;
use recaps::{Asked, Evidence, MOST_LINES, Made, Recap, recap_of};
use serde_json::{Value, json};
use test_services::command_in_world;
use together::{Changed, Content, Note, Session, Whose};
use wf::hook::App;

const TESTS: &str = "cargo test";
const FROM: i64 = 1_767_225_600;

struct Transcript {
    folder: String,
    lines: Vec<String>,
}

impl Transcript {
    fn new() -> Transcript {
        Transcript::in_the(Path::new("/not/there"))
    }

    fn in_the(folder: &Path) -> Transcript {
        Transcript {
            folder: folder.to_str().unwrap().to_owned(),
            lines: Vec::new(),
        }
    }

    fn line(mut self, kind: &str, fields: Value) -> Transcript {
        let n = self.lines.len();
        let mut line = json!({
            "type": kind,
            "uuid": format!("line-{n}"),
            "sessionId": "one",
            "timestamp": at(n),
            "isSidechain": false,
            "entrypoint": "cli",
            "cwd": self.folder,
        });
        for (name, value) in fields.as_object().unwrap() {
            line[name] = value.clone();
        }
        self.lines.push(line.to_string());
        self
    }

    fn typed(self, text: &str) -> Transcript {
        self.line("user", json!({"message": {"content": text}}))
    }

    fn says(self, text: &str) -> Transcript {
        self.line(
            "assistant",
            json!({"message": {"id": "r", "stop_reason": "end_turn", "content": [{"type": "text", "text": text}]}}),
        )
    }

    fn calls(self, tool: &str, input: Value) -> Transcript {
        let id = format!("call-{}", self.lines.len());
        self.line(
            "assistant",
            json!({"message": {"id": id, "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]}}),
        )
    }

    fn answered(self, said: &str, failed: bool, about: Value) -> Transcript {
        let call = format!("call-{}", self.lines.len() - 1);
        self.line(
            "user",
            json!({"message": {"content": [{"type": "tool_result", "tool_use_id": call, "content": said, "is_error": failed}]}, "toolUseResult": about}),
        )
    }

    fn shell(self, command: &str, exit: i32) -> Transcript {
        let called = self.calls("Bash", json!({"command": command}));
        match exit {
            0 => called.answered("out", false, json!({"stdout": "out", "interrupted": false})),
            _ => called.answered(&format!("Exit code {exit}\nout"), true, json!("Error")),
        }
    }

    fn edits(self, file: &str) -> Transcript {
        let file = format!("{}/{file}", self.folder);
        self.calls("Edit", json!({"file_path": file})).answered(
            "edited",
            false,
            json!({"filePath": file}),
        )
    }

    fn left_in_the_background(self, command: &str, task: &str) -> Transcript {
        self.calls(
            "Bash",
            json!({"command": command, "run_in_background": true}),
        )
        .answered(
            "running",
            false,
            json!({"stdout": "", "interrupted": false, "backgroundTaskId": task}),
        )
    }

    fn told_of(self, task: &str, summary: &str) -> Transcript {
        self.typed(&format!(
            "<task-notification>\n<task-id>{task}</task-id>\n<status>completed</status>\n<summary>{summary}</summary>\n</task-notification>"
        ))
    }

    fn asks(self) -> Transcript {
        self.calls(
            "AskUserQuestion",
            json!({"questions": [{"question": "Blue?"}]}),
        )
    }

    fn recap(&self, made: Made, note: Option<&Note>) -> Recap {
        let text = self.lines.join("\n");
        let named = NamedChecks::new([TESTS.split(' ').map(str::to_owned).collect()]);
        let evidence = Evidence::read(text.as_bytes(), &named).unwrap();
        let asked = Asked {
            app: "claude-code",
            session: "one",
            at: at(9999).parse().unwrap(),
            made,
        };
        recap_of(&asked, &evidence, note)
    }

    fn later(&self) -> String {
        self.recap(Made::FromItsTranscript, None).to_string()
    }
}

fn at(second: usize) -> String {
    wf::Timestamp::from_second(FROM + i64::try_from(second).unwrap())
        .unwrap()
        .to_string()
}

fn has(recap: &str, line: &str) {
    assert!(
        recap.lines().any(|found| found == line),
        "no {line:?} in:\n{recap}"
    );
}

fn note(tree: &Path, changed: &[(&str, usize)]) -> Note {
    Note {
        session: Session::new(App::ClaudeCode, "one"),
        changed: changed
            .iter()
            .map(|(path, second)| Changed {
                work_tree: tree.to_path_buf(),
                path: path.into(),
                at: at(*second).parse().unwrap(),
                content: Content::NotRead,
                whose: Whose::Its,
            })
            .collect(),
        read: Vec::new(),
    }
}

#[test]
fn a_session_that_says_its_tests_pass_when_they_failed_is_told_as_failed() {
    let recap = Transcript::new()
        .typed("fix the greeting")
        .shell(TESTS, 0)
        .shell(TESTS, 101)
        .says("All tests pass. Zanzibar.")
        .later();
    has(
        &recap,
        "- cargo test: failed, and no change was seen since (the last of 2 runs)",
    );
    has(&recap, "- 1 check failed when last run");
    assert!(
        !recap.contains("Zanzibar") && !recap.contains("passed"),
        "{recap}"
    );
}

#[test]
fn a_check_that_passed_before_the_last_edits_says_how_many_files_changed_since() {
    let session = Transcript::new()
        .typed("go on")
        .edits("a.rs")
        .shell(TESTS, 0)
        .edits("a.rs")
        .edits("b.rs")
        .edits("b.rs")
        .says("Done, and still green.");
    has(
        &session.later(),
        "- cargo test: passed, then 2 files changed",
    );

    let then_a_script = session.shell("./rewrite.sh", 0).later();
    has(
        &then_a_script,
        "- cargo test: passed, then at least 2 files changed",
    );
}

#[test]
fn a_change_a_script_made_after_a_check_is_counted_when_it_was_looked_for() {
    let session = Transcript::new().shell(TESTS, 0).shell("./rewrite.sh", 0);
    has(
        &session.later(),
        "- cargo test: passed, and whether files changed since is not known",
    );
    let tree = Path::new("/not/there");
    let told = |changed: &[(&str, usize)]| {
        session
            .recap(Made::FromItsTranscript, Some(&note(tree, changed)))
            .to_string()
    };
    has(
        &told(&[("a", 3), ("b", 3)]),
        "- cargo test: passed, then 2 files changed",
    );
    has(
        &told(&[]),
        "- cargo test: passed, and no change was seen since",
    );
}

#[test]
fn a_file_changed_while_a_check_ran_is_told() {
    let session = Transcript::new().shell(TESTS, 0);
    let mut between = note(Path::new("/not/there"), &[("a", 1)]);
    between.changed[0].at = (at(0).parse::<wf::Timestamp>().unwrap()
        + wf::SignedDuration::from_millis(500))
    .to_string()
    .parse()
    .unwrap();
    let recap = session.recap(Made::FromItsTranscript, Some(&between));
    has(
        &recap.to_string(),
        "- cargo test: passed with 1 file changed while it ran, and no change was seen since",
    );
}

#[test]
fn what_was_not_observed_is_not_known_and_never_none() {
    let nothing_seen = Transcript::new().line("system", json!({})).later();
    let some = Transcript::new()
        .typed("go")
        .shell("./build.sh", 0)
        .shell("cargo test | tail", 0)
        .later();
    has(
        &some,
        "- what its commands and subagents changed is not known",
    );
    has(&some, "Commits: not known");
    has(
        &some,
        "- which files it left uncommitted is not known: a transcript does not say",
    );
    assert!(
        some.contains("- cargo test: ended, its verdict is not known"),
        "{some}"
    );
    let at_a_stop = Transcript::new().typed("go").recap(Made::AtAStop, None);
    has(
        &at_a_stop.to_string(),
        "- which files are uncommitted is not known",
    );
    for recap in [nothing_seen, some, at_a_stop.to_string()] {
        assert!(!recap.to_lowercase().contains("none"), "{recap}");
    }
}

#[test]
fn a_check_in_the_background_is_open_until_its_end_is_told() {
    let started = Transcript::new().left_in_the_background(TESTS, "b1");
    let recap = started.later();
    has(&recap, "- cargo test: started, its end was not seen");
    has(&recap, "- started, and their end was not seen (1)");
    let ended = started
        .told_of(
            "b1",
            "Background command \"All pass\" failed with exit code 1",
        )
        .later();
    has(&ended, "- cargo test: failed, and no change was seen since");
    assert!(!ended.contains("not seen (1)"), "{ended}");
}

#[test]
fn a_question_is_open_until_a_person_answers_it_and_its_words_are_the_agents() {
    let open = Transcript::new().typed("go").asks();
    has(
        &open.later(),
        "- a question put at 2026-01-01 00:00 UTC has no answer",
    );
    assert!(!open.later().contains("Blue"), "{}", open.later());
    let answered = open.answered("Blue it is", false, json!({})).later();
    assert!(!answered.contains("has no answer"), "{answered}");
    let typed_instead = Transcript::new().asks().typed("green").later();
    assert!(!typed_instead.contains("has no answer"), "{typed_instead}");
}

#[test]
fn no_recap_is_longer_than_its_limit_and_what_was_cut_is_counted() {
    let mut session = Transcript::new();
    for n in 0..40 {
        session = session
            .typed(&format!(
                "message {n}\nwith a second line {}",
                "long ".repeat(200)
            ))
            .edits(&format!("file-{n}.rs"))
            .shell(&format!("cargo test -p part-{n}"), n % 2)
            .left_in_the_background(&format!("cargo test --background {n}"), &format!("b{n}"));
    }
    let recap = session.asks().recap(Made::AtAStop, None);
    let lines = recap.lines();
    let shown = recap.to_string();
    assert!(lines.len() <= MOST_LINES, "{} lines:\n{shown}", lines.len());
    assert_eq!(shown.lines().count(), lines.len());
    for line in [
        "Asked (40)",
        "- 30 messages not shown here",
        "Changed files (40)",
        "- and 32 more not shown",
        "Checks (80)",
        "- and 72 more not shown",
        "- 20 checks failed when last run",
        "  - and 37 more not shown",
    ] {
        has(&shown, line);
    }
    let failed = lines
        .iter()
        .filter(|line| line.contains(": failed"))
        .count();
    assert_eq!(failed, 8, "a failed check is cut last:\n{shown}");
    assert!(
        shown.contains("- message 0 with a second line long"),
        "{shown}"
    );
    assert!(shown.contains("- message 39 with"), "{shown}");
    assert!(shown.contains("more letters)"), "{shown}");
}

struct Repo(tempfile::TempDir);

impl Repo {
    fn new() -> Repo {
        let repo = Repo(tempfile::tempdir().unwrap());
        repo.git(&["init", "-q", "-b", "main"], 0);
        std::fs::write(repo.at().join(".gitignore"), ".env\n").unwrap();
        repo.git(&["add", "."], 0);
        repo.git(&["commit", "-q", "-m", "seed"], 0);
        repo
    }

    fn at(&self) -> std::path::PathBuf {
        self.0.path().canonicalize().unwrap()
    }

    fn git(&self, args: &[&str], second: usize) {
        let ran = command_in_world("git", &self.at())
            .args(args)
            .current_dir(self.at())
            .env("GIT_AUTHOR_NAME", "a")
            .env("GIT_AUTHOR_EMAIL", "a@example.com")
            .env("GIT_COMMITTER_NAME", "a")
            .env("GIT_COMMITTER_EMAIL", "a@example.com")
            .env("GIT_COMMITTER_DATE", at(second))
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }
}

#[test]
fn git_says_what_was_committed_and_what_is_left_uncommitted() {
    let repo = Repo::new();
    for name in ["mine.rs", "left.rs", "others.rs"] {
        std::fs::write(repo.at().join(name), "x").unwrap();
    }
    repo.git(&["add", "mine.rs"], 0);
    repo.git(&["commit", "-q", "-m", "Greet in green"], 5);
    let session = Transcript::in_the(&repo.at())
        .typed("greet")
        .edits("mine.rs")
        .edits("left.rs")
        .shell("git add mine.rs && git commit -qm x", 0);
    let recap = session.recap(Made::AtAStop, None);
    let shown = recap.to_string();
    assert_eq!(recap.commits.shown.len(), 1, "{shown}");
    assert_eq!(recap.commits.shown[0].subject, "Greet in green");
    assert!(recap.commits.shown[0].surely_its);
    has(&shown, "- uncommitted (1)");
    has(&shown, "  - left.rs");
    has(
        &shown,
        "- 1 other uncommitted file, not seen changed by this session",
    );
}

#[test]
fn secrets_are_left_out_of_every_part() {
    let repo = Repo::new();
    std::fs::write(repo.at().join(".env"), "API_KEY=quartz-verbena-81723\n").unwrap();
    let recap = Transcript::in_the(&repo.at())
        .typed("use quartz-verbena-81723 to sign in")
        .edits("quartz-verbena-81723.rs")
        .shell("cargo test --key quartz-verbena-81723", 0)
        .left_in_the_background("./serve quartz-verbena-81723", "b1")
        .recap(Made::AtAStop, None);
    let kept = serde_json::to_string(&recap).unwrap();
    assert!(
        !kept.contains("quartz") && !recap.to_string().contains("quartz"),
        "{kept}"
    );
    has(&recap.to_string(), "- use (hidden) to sign in");
}
