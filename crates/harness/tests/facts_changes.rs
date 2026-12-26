#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use jiff::{SignedDuration, Timestamp};
use support::{answers, git, succeeds, wfactory};
use wf::{Value, json};

const GONE: &str = "0123456789012345678901234567890123456789";

struct Checkout {
    dir: tempfile::TempDir,
    now: Timestamp,
}

#[derive(Default)]
struct Session {
    lines: Vec<Value>,
}

#[expect(
    clippy::disallowed_methods,
    reason = "the binary counts --since back from its own clock, so the test dates its fixtures by it too"
)]
fn now() -> Timestamp {
    Timestamp::now()
}

fn hours_before(now: Timestamp, hours: i64) -> Timestamp {
    now.checked_sub(SignedDuration::from_hours(hours)).unwrap()
}

impl Session {
    fn calls(mut self, at: Timestamp, tool: &str, input: &Value, said: &str) -> Session {
        let id = format!("call-{}", self.lines.len());
        self.lines
            .push(json!({"type": "assistant", "timestamp": at, "message": {
                "id": format!("reply-{id}"), "model": "a-model", "stop_reason": "tool_use",
                "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}],
            }}));
        self.lines.push(
            json!({"type": "user", "timestamp": at, "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "is_error": false, "content": said},
            ]}}),
        );
        self
    }

    fn edits(self, at: Timestamp, file: &Path) -> Session {
        self.calls(at, "Edit", &json!({ "file_path": file }), "edited")
    }

    fn runs(self, at: Timestamp, command: &str, said: &str) -> Session {
        self.calls(at, "Bash", &json!({ "command": command }), said)
    }

    fn opens(self, at: Timestamp, number: u64) -> Session {
        let said = format!("https://github.com/o/r/pull/{number}");
        self.runs(at, "gh pr create --fill", &said).names(number)
    }

    fn names(mut self, number: u64) -> Session {
        self.lines.push(json!({
            "type": "pr-link", "prNumber": number, "prRepository": "o/r",
            "prUrl": format!("https://github.com/o/r/pull/{number}"),
        }));
        self
    }
}

impl Checkout {
    fn new() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            now: now(),
        };
        for folder in ["repo", "bin", "config"] {
            std::fs::create_dir(checkout.at(folder)).unwrap();
        }
        let root = checkout.root();
        git(&root, &["init", "-q", "-b", "main"]);
        git(
            &root,
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        );
        checkout.commits(400, "Seed", &["seed.txt"]);
        checkout.fetches();
        checkout.gh("echo 'gh: you are not signed in' >&2; exit 1");
        checkout
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn root(&self) -> PathBuf {
        self.at("repo")
    }

    fn ago(&self, hours: i64) -> Timestamp {
        hours_before(self.now, hours)
    }

    fn gh(&self, script: &str) {
        os::write_program(self.at("bin/gh"), format!("#!/bin/sh\n{script}\n")).unwrap();
    }

    fn github_has(&self, pages: &[&[Value]]) {
        for (nth, nodes) in pages.iter().enumerate() {
            let goes_on = nth + 1 < pages.len();
            let page = json!({"data": {"repository": {"nameWithOwner": "o/r", "pullRequests": {
                "pageInfo": {"hasNextPage": goes_on, "endCursor": goes_on.then(|| format!("page{}", nth + 1))},
                "nodes": nodes,
            }}}});
            std::fs::write(self.at(&format!("page{nth}")), page.to_string()).unwrap();
        }
        let here = self.dir.path().display();
        self.gh(&format!(
            "echo call >> '{here}/calls'\nfor word in \"$@\"; do case \"$word\" in after=*) exec cat \"{here}/${{word#after=}}\";; esac; done\nexec cat '{here}/page0'"
        ));
    }

    fn git_at(&self, hours: i64, args: &[&str]) {
        let at = self.ago(hours).to_string();
        let mut command = Command::new("git");
        command
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_AUTHOR_DATE", &at)
            .env("GIT_COMMITTER_DATE", &at)
            .current_dir(self.root());
        succeeds(command);
    }

    fn commits(&self, hours: i64, subject: &str, files: &[&str]) -> String {
        for file in files {
            std::fs::write(self.root().join(file), subject).unwrap();
        }
        self.git_at(hours, &["add", "--all"]);
        self.git_at(hours, &["commit", "-q", "-m", subject]);
        git(&self.root(), &["rev-parse", "HEAD"])
    }

    fn fetches(&self) {
        git(
            &self.root(),
            &["update-ref", "refs/remotes/origin/main", "main"],
        );
    }

    fn pull(&self, number: u64, hours: i64, branch: &str, merge: &str, commit: &str) -> Value {
        json!({
            "number": number, "updatedAt": self.now, "mergedAt": self.ago(hours),
            "headRefName": branch, "headRepository": {"nameWithOwner": "o/r"},
            "mergeCommit": {"oid": merge},
            "commits": {"nodes": [{"commit": {
                "oid": commit, "authoredDate": self.ago(hours + 1), "messageHeadline": "Work",
            }}]},
        })
    }

    fn has_a_session(&self, session: &str, branch: &str, wrote: Session) {
        self.writes(&format!("{session}.jsonl"), session, branch, wrote);
    }

    fn writes(&self, file: &str, session: &str, branch: &str, wrote: Session) {
        let path = self
            .at("config")
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&self.root()))
            .join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let lines = wrote.lines.into_iter().enumerate().map(|(nth, mut line)| {
            line["sessionId"] = json!(session);
            if line["type"] != "pr-link" {
                line["uuid"] = json!(format!("line-{nth}"));
                line["cwd"] = json!(self.root());
                line["gitBranch"] = json!(branch);
                line["entrypoint"] = json!("cli");
            }
            format!("{line}\n")
        });
        std::fs::write(path, lines.collect::<String>()).unwrap();
    }

    fn asked(&self, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        let path = std::env::var("PATH").unwrap();
        command
            .args(["facts", "changes", "--since", "7d"])
            .args(args)
            .current_dir(self.root())
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .env("WF_GITHUB_FILE", self.at("github.json"))
            .env(lane::CONFIG_DIR_VAR, self.at("config"));
        command
    }

    fn shown(&self) -> Value {
        answers(self.asked(&["--json"]))
    }
}

type Linked<'a> = (Option<u64>, Vec<(&'a str, &'a str)>);

fn sessions_of(shown: &Value) -> Vec<Linked<'_>> {
    let changes = shown["changes"].as_array().unwrap().iter();
    changes
        .map(|change| {
            let links = change["sessions"].as_array().unwrap().iter();
            let links = links.map(|link| {
                let text = |name: &str| link[name].as_str().unwrap();
                (text("session"), text("linked_by"))
            });
            (change["pull_request"].as_u64(), links.collect())
        })
        .collect()
}

fn unlinked(shown: &Value) -> Vec<(&str, Option<&str>)> {
    let sessions = shown["sessions_linked_to_nothing"].as_array().unwrap();
    sessions
        .iter()
        .map(|one| (one["session"].as_str().unwrap(), one["branch"].as_str()))
        .collect()
}

#[test]
fn who_opened_or_worked_on_a_pull_request_is_linked_and_who_read_or_commented_on_it_is_not() {
    let checkout = Checkout::new();
    let squash = checkout.commits(20, "Greet (#7)", &["greeting.txt"]);
    checkout.fetches();
    checkout.github_has(&[&[checkout.pull(7, 20, "greet", &squash, GONE)]]);
    let greeting = checkout.root().join("greeting.txt");
    checkout.has_a_session(
        "opened-it",
        "greet",
        Session::default()
            .edits(checkout.ago(22), &greeting)
            .opens(checkout.ago(21), 7),
    );
    checkout.has_a_session(
        "fixed-it",
        "greet",
        Session::default().edits(checkout.ago(21), &greeting),
    );
    let address = "https://github.com/o/r/pull/7";
    checkout.has_a_session(
        "commented",
        "greet",
        Session::default()
            .runs(checkout.ago(21), "gh pr view 7", address)
            .runs(checkout.ago(21), "gh pr comment 7 --body fine", address)
            .names(7),
    );
    checkout.has_a_session(
        "commented-beside-its-own-work",
        "main",
        Session::default()
            .edits(checkout.ago(21), &checkout.root().join("other.txt"))
            .runs(checkout.ago(21), "gh pr comment 7 --body fine", address)
            .names(7),
    );
    let shown = checkout.shown();
    assert_eq!(
        sessions_of(&shown),
        [(
            Some(7),
            vec![("opened-it", "pull_request"), ("fixed-it", "branch")]
        )],
        "the squash commit is no session's, and its pull request's commit is not in this checkout"
    );
    assert_eq!(shown["changes"][0]["title"], "Greet (#7)");
    assert_eq!(unlinked(&shown), [("commented-beside-its-own-work", None)]);
}

#[test]
fn one_session_has_all_its_pull_requests_though_they_are_on_several_pages() {
    let checkout = Checkout::new();
    let merges = [(7, 22), (8, 21), (9, 20)].map(|(number, hours)| {
        let subject = format!("Step {number} (#{number})");
        let merge = checkout.commits(hours, &subject, &[&format!("{number}.txt")]);
        checkout.pull(number, hours, &format!("step-{number}"), &merge, GONE)
    });
    checkout.fetches();
    let [first, second, third] = merges;
    checkout.github_has(&[&[third, second], &[first]]);
    let opens = Session::default()
        .opens(checkout.ago(23), 7)
        .opens(checkout.ago(22), 8)
        .opens(checkout.ago(21), 9);
    checkout.has_a_session("one", "main", opens);
    let its = || vec![("one", "pull_request")];
    assert_eq!(
        sessions_of(&checkout.shown()),
        [(Some(9), its()), (Some(8), its()), (Some(7), its())]
    );
    let calls = std::fs::read_to_string(checkout.at("calls")).unwrap();
    assert_eq!(calls.lines().count(), 2, "one call for each page");
}

#[test]
fn a_push_without_a_pull_request_goes_to_the_session_that_edited_what_was_committed() {
    let checkout = Checkout::new();
    let told = checkout.commits(21, "Say more", &["more.txt"]);
    checkout.commits(20, "Say hello", &["hello.txt"]);
    checkout.fetches();
    checkout.github_has(&[&[]]);
    let said = format!("[main {}] Say more\n 1 file changed", &told[..7]);
    checkout.has_a_session(
        "was-told",
        "main",
        Session::default().runs(checkout.ago(21), "git commit -am 'Say more'", &said),
    );
    let hello = checkout.root().join("hello.txt");
    checkout.has_a_session(
        "edited-it",
        "main",
        Session::default().edits(checkout.ago(21), &hello).runs(
            checkout.ago(19),
            "git commit -qam 'Say hello'",
            "",
        ),
    );
    assert_eq!(
        sessions_of(&checkout.shown()),
        [
            (None, vec![("edited-it", "commits")]),
            (None, vec![("was-told", "commits")])
        ]
    );
}

#[test]
fn a_session_that_led_to_nothing_has_its_branch_only_while_that_exists() {
    let checkout = Checkout::new();
    git(&checkout.root(), &["branch", "kept"]);
    checkout.github_has(&[&[]]);
    let file = checkout.root().join("draft.txt");
    for (session, branch, hours) in [
        ("on-a-branch", "kept", 5),
        ("on-a-deleted-one", "deleted", 6),
        ("before-the-period", "kept", 300),
    ] {
        let edits = Session::default().edits(checkout.ago(hours), &file);
        checkout.has_a_session(session, branch, edits);
    }
    std::fs::write(checkout.root().join(".gitignore"), "private/\n").unwrap();
    let ignored = checkout.root().join("private/notes.txt");
    for (session, file) in [
        ("only-outside", checkout.at("notes.txt")),
        ("only-what-git-ignores", ignored),
    ] {
        let edits = Session::default().edits(checkout.ago(5), &file);
        checkout.has_a_session(session, "kept", edits);
    }
    let shown = checkout.shown();
    assert_eq!(
        unlinked(&shown),
        [("on-a-branch", Some("kept")), ("on-a-deleted-one", None)]
    );
}

#[test]
fn without_github_merges_are_read_from_git_and_the_output_says_what_may_be_missing() {
    let checkout = Checkout::new();
    let root = checkout.root();
    git(&root, &["switch", "-q", "-c", "greet"]);
    checkout.commits(22, "Work", &["greeting.txt"]);
    git(&root, &["switch", "-q", "main"]);
    let merge = "Merge pull request #7 from o/greet";
    checkout.git_at(
        21,
        &[
            "merge", "-q", "--no-ff", "-m", merge, "-m", "Greet", "greet",
        ],
    );
    checkout.commits(20, "Part (#8)", &["part.txt"]);
    checkout.fetches();
    let edits = |file: &str| Session::default().edits(checkout.ago(23), &root.join(file));
    checkout.has_a_session("merged", "greet", edits("greeting.txt"));
    checkout.has_a_session("squashed", "part", edits("part.txt").names(8));
    let shown = checkout.shown();
    assert_eq!(
        sessions_of(&shown),
        [
            (Some(8), vec![("squashed", "pull_request")]),
            (Some(7), vec![("merged", "branch")])
        ]
    );
    assert_eq!(shown["changes"][1]["title"], "Greet (#7)");
    let why = shown["github_not_read"].as_str().unwrap();
    assert!(why.contains("not signed in"), "{why}");
    let words = String::from_utf8(succeeds(checkout.asked(&[])).stdout).unwrap();
    assert!(words.contains("What may be missing: "), "{words}");
}

#[test]
fn what_a_subagent_did_belongs_to_the_session_that_started_it() {
    let checkout = Checkout::new();
    let squash = checkout.commits(20, "Greet (#7)", &["greeting.txt"]);
    checkout.fetches();
    checkout.github_has(&[&[checkout.pull(7, 20, "greet", &squash, GONE)]]);
    let asks = Session::default().runs(checkout.ago(23), "ls", "");
    checkout.has_a_session("asked", "main", asks);
    let greeting = checkout.root().join("greeting.txt");
    checkout.writes(
        "asked/subagents/agent-1.jsonl",
        "asked",
        "greet",
        Session::default().edits(checkout.ago(21), &greeting),
    );
    let codex = checkout.at("codex");
    std::fs::create_dir(&codex).unwrap();
    let meta = |id: &str, branch: &str| {
        json!({"timestamp": checkout.ago(23), "type": "session_meta", "payload": {
            "id": id, "session_id": "of-codex", "cwd": checkout.root(), "source": "cli",
            "git": {"branch": branch},
        }})
    };
    let changed = json!({"timestamp": checkout.ago(21), "type": "event_msg", "payload": {
        "type": "item_completed", "item": {
            "type": "FileChange", "id": "1", "status": "completed",
            "changes": {greeting.display().to_string(): {"type": "update"}},
        },
    }});
    let own = format!("{}\n", meta("of-codex", "main"));
    std::fs::write(codex.join("own.jsonl"), own).unwrap();
    let of_a_subagent = format!("{}\n{changed}\n", meta("its-subagent", "greet"));
    std::fs::write(codex.join("subagent.jsonl"), of_a_subagent).unwrap();
    let folder = codex.display().to_string();
    let shown = answers(checkout.asked(&["--json", "--transcripts", &folder]));
    assert_eq!(
        sessions_of(&shown),
        [(Some(7), vec![("asked", "branch"), ("of-codex", "branch")])]
    );
    assert_eq!(unlinked(&shown), []);
}
