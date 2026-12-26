#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use jiff::{SignedDuration, Timestamp};
use support::{answers, git, succeeds, wfactory};
use wf::{Value, json};

const GONE: &str = "0123456789012345678901234567890123456789";

const REFUSED: &str = "The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file).";
const WITH_A_REASON: &str = " To tell you how to proceed, the user said:\n";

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
    fn calls(self, at: Timestamp, tool: &str, input: &Value, said: &str) -> Session {
        self.gets(at, tool, input, (said, false))
    }

    fn gets(
        mut self,
        at: Timestamp,
        tool: &str,
        input: &Value,
        (said, failed): (&str, bool),
    ) -> Session {
        let id = format!("call-{}", self.lines.len());
        self.lines
            .push(json!({"type": "assistant", "timestamp": at, "message": {
                "id": format!("reply-{id}"), "model": "a-model", "stop_reason": "tool_use",
                "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}],
            }}));
        self.lines.push(
            json!({"type": "user", "timestamp": at, "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": said},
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

    fn fails(self, at: Timestamp, command: &str, said: &str) -> Session {
        self.gets(at, "Bash", &json!({ "command": command }), (said, true))
    }

    fn opens(self, at: Timestamp, number: u64) -> Session {
        let said = format!("https://github.com/o/r/pull/{number}");
        self.runs(at, "gh pr create --fill", &said).names(number)
    }

    fn replaces(self, at: Timestamp, file: &Path, old: &str, new: &str) -> Session {
        let input = json!({"file_path": file, "old_string": old, "new_string": new});
        self.calls(at, "Edit", &input, "edited")
    }

    fn writes(self, at: Timestamp, file: &Path, content: &str) -> Session {
        let input = json!({"file_path": file, "content": content});
        self.calls(at, "Write", &input, "written")
    }

    fn hears(mut self, at: Timestamp, text: &str) -> Session {
        let message = json!({"content": [{"type": "text", "text": text}]});
        self.lines
            .push(json!({"type": "user", "timestamp": at, "message": message}));
        self
    }

    fn answers(mut self, at: Timestamp, text: &str) -> Session {
        let id = format!("answer-{}", self.lines.len());
        self.lines
            .push(json!({"type": "assistant", "timestamp": at, "message": {
                "id": id, "model": "a-model", "stop_reason": "end_turn",
                "content": [{"type": "text", "text": text}],
            }}));
        self
    }

    fn meets_a_refusal(self, at: Timestamp, why: &str) -> Session {
        let said = format!("{REFUSED}{why}");
        self.gets(at, "Bash", &json!({"command": "ls"}), (&said, true))
    }

    fn forked(mut self, from: &str) -> Session {
        for line in &mut self.lines {
            line["forkedFrom"] = json!({"sessionId": from, "messageUuid": "line-0"});
        }
        self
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
        let files: Vec<_> = files.iter().map(|file| (*file, subject)).collect();
        self.commits_text(hours, subject, &files)
    }

    fn commits_text(&self, hours: i64, subject: &str, files: &[(&str, &str)]) -> String {
        for (file, text) in files {
            std::fs::write(self.root().join(file), text).unwrap();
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
                "oid": commit, "authoredDate": self.ago(hours + 1), "message": "Work",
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
            if line["type"] == "assistant" {
                let reply = line["message"]["id"].as_str().unwrap();
                line["message"]["id"] = json!(format!("{session}-{reply}"));
            }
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

    fn codex_item(&self, hours: i64, item: &Value) -> Value {
        json!({"timestamp": self.ago(hours), "type": "event_msg", "payload": {
            "type": "item_completed", "item": item,
        }})
    }

    fn changed_by_codex(&self, hours: i64, file: &str) -> Value {
        let file = self.root().join(file).display().to_string();
        let item = json!({
            "type": "FileChange", "id": format!("change-{hours}"), "status": "completed",
            "changes": {file: {"type": "update"}},
        });
        self.codex_item(hours, &item)
    }

    fn run_by_codex(&self, hours: i64, command: &str, said: &str) -> Value {
        let item = json!({
            "type": "CommandExecution", "id": format!("run-{hours}"), "status": "completed",
            "command": ["bash", "-lc", command], "cwd": self.root(), "exit_code": 0,
            "aggregated_output": said,
        });
        self.codex_item(hours, &item)
    }

    fn codex_wrote(&self, file: &str, (id, branch): (&str, &str), lines: &[Value]) {
        let codex = self.at("codex");
        std::fs::create_dir_all(&codex).unwrap();
        let session = if file == "subagent" { "of-codex" } else { id };
        let meta = json!({"timestamp": self.ago(23), "type": "session_meta", "payload": {
            "id": id, "session_id": session, "cwd": self.root(), "source": "cli",
            "git": {"branch": branch},
        }});
        let lines = std::iter::once(&meta).chain(lines);
        let lines: String = lines.map(|line| format!("{line}\n")).collect();
        std::fs::write(codex.join(format!("{file}.jsonl")), lines).unwrap();
    }

    fn asked(&self, args: &[&str]) -> Command {
        self.facts(&[&["changes", "--since", "7d"], args].concat())
    }

    fn facts(&self, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        let path = std::env::var("PATH").unwrap();
        command
            .arg("facts")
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

    fn listed(&self) -> Value {
        answers(self.facts(&["list", "--since", "30d", "--json"]))
    }

    fn has_a_merged_change(&self) -> PathBuf {
        let squash = self.commits(200, "Greet (#7)", &["greeting.txt"]);
        self.fetches();
        self.github_has(&[&[self.pull(7, 200, "greet", &squash, GONE)]]);
        self.root().join("greeting.txt")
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
    std::fs::write(checkout.root().join(".gitignore"), "private/\n").unwrap();
    let review = checkout.root().join("private/review.md");
    let comments = "gh pr comment 7 --body-file private/review.md";
    let reviews = || {
        Session::default().edits(checkout.ago(21), &review).runs(
            checkout.ago(21),
            comments,
            address,
        )
    };
    checkout.has_a_session("wrote-a-review", "greet", reviews().names(7));
    checkout.has_a_session("wrote-a-review-unnamed", "greet", reviews());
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
    let first = Session::default().edits(checkout.ago(9), &file);
    checkout.has_a_session("ended-on-a-deleted-one", "kept", first);
    let last = Session::default().edits(checkout.ago(8), &file);
    checkout.writes(
        "ended-on-a-deleted-one/subagents/agent-1.jsonl",
        "ended-on-a-deleted-one",
        "deleted",
        last,
    );
    let shown = checkout.shown();
    assert_eq!(
        unlinked(&shown),
        [
            ("on-a-branch", Some("kept")),
            ("on-a-deleted-one", None),
            ("ended-on-a-deleted-one", None)
        ]
    );
}

#[test]
fn the_last_branch_is_that_of_the_last_work_in_any_checkout_of_this_repository_and_in_no_other() {
    let checkout = Checkout::new();
    let root = checkout.root();
    git(&root, &["branch", "beside"]);
    git(&root, &["worktree", "add", "-q", "-b", "kept", "../wt"]);
    checkout.github_has(&[&[]]);
    let here = root.join("draft.txt");
    let in_the_worktree = checkout.at("wt/draft.txt");
    let edits = |hours: i64, file: &Path| Session::default().edits(checkout.ago(hours), file);
    let commits_elsewhere = "cd ../other && git commit -m x";
    let commits_in_the_worktree = "cd ../wt && git commit -m x";
    let commits_somewhere = "cd \"$THERE\" && git commit -m x";
    let (on_main, on_kept) = ("[main 1a2b3c4] x", "[kept 1a2b3c4] x");
    for (session, branch, wrote) in [
        (
            "then-committed-elsewhere",
            "kept",
            edits(3, &here).runs(checkout.ago(2), commits_elsewhere, on_main),
        ),
        (
            "then-committed-somewhere",
            "kept",
            edits(4, &here).runs(checkout.ago(2), commits_somewhere, on_main),
        ),
        (
            "edited-a-worktree-from-here",
            "beside",
            Session::default()
                .runs(checkout.ago(6), commits_in_the_worktree, on_kept)
                .edits(checkout.ago(5), &in_the_worktree),
        ),
        (
            "edited-a-worktree-of-an-untold-branch",
            "beside",
            edits(7, &here).edits(checkout.ago(6), &in_the_worktree),
        ),
    ] {
        checkout.has_a_session(session, branch, wrote);
    }
    assert_eq!(
        unlinked(&checkout.shown()),
        [
            ("then-committed-elsewhere", Some("kept")),
            ("then-committed-somewhere", None),
            ("edited-a-worktree-from-here", Some("kept")),
            ("edited-a-worktree-of-an-untold-branch", None)
        ]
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
    checkout.codex_wrote("own", ("of-codex", "main"), &[]);
    let changed = checkout.changed_by_codex(21, "greeting.txt");
    checkout.codex_wrote("subagent", ("its-subagent", "greet"), &[changed]);
    let folder = codex.display().to_string();
    let shown = answers(checkout.asked(&["--json", "--transcripts", &folder]));
    assert_eq!(
        sessions_of(&shown),
        [(Some(7), vec![("asked", "branch"), ("of-codex", "branch")])]
    );
    assert_eq!(unlinked(&shown), []);
}

#[test]
fn a_file_edited_through_a_link_or_in_a_submodule_does_not_end_the_command() {
    let checkout = Checkout::new();
    let root = checkout.root();
    let head = git(&root, &["rev-parse", "HEAD"]);
    let submodule = format!("160000,{head},vendored");
    git(&root, &["update-index", "--add", "--cacheinfo", &submodule]);
    std::fs::write(root.join(".gitignore"), "private/\n").unwrap();
    for folder in ["skills", "private", "vendored"] {
        std::fs::create_dir(root.join(folder)).unwrap();
    }
    std::fs::create_dir(checkout.at("outside")).unwrap();
    for (link, to) in [
        ("linked", "skills"),
        ("linked-to-private", "private"),
        ("linked-out", "../outside"),
        ("leads-nowhere", "gone"),
    ] {
        std::os::unix::fs::symlink(to, root.join(link)).unwrap();
    }
    checkout.github_has(&[&[]]);
    for (hours, session, file) in [
        (3, "through-a-link", "linked/greet/skill.md"),
        (4, "to-what-git-ignores", "linked-to-private/notes.md"),
        (5, "to-the-outside", "linked-out/notes.md"),
        (6, "to-nowhere", "leads-nowhere/notes.md"),
        (7, "in-a-submodule", "vendored/a.txt"),
    ] {
        let edits = Session::default().edits(checkout.ago(hours), &root.join(file));
        checkout.has_a_session(session, "main", edits);
    }
    assert_eq!(
        unlinked(&checkout.shown()),
        [
            ("through-a-link", None),
            ("to-the-outside", None),
            ("to-nowhere", None),
            ("in-a-submodule", None)
        ]
    );
}

#[test]
fn a_pull_request_merged_by_rebase_is_one_change_though_a_subject_is_long() {
    let checkout = Checkout::new();
    let long =
        "Say hello to everyone who opens the door, in the language that they last spoke here";
    checkout.commits(21, long, &["hello.txt"]);
    let last = checkout.commits(20, "Say goodbye", &["goodbye.txt"]);
    checkout.fetches();
    let mut pull = checkout.pull(7, 19, "greet", &last, GONE);
    let commit = |id: &str, hours: i64, message: &str| {
        let cut: String = message.chars().take(69).collect();
        json!({"commit": {
            "oid": id, "authoredDate": checkout.ago(hours), "message": message,
            "messageHeadline": if cut == message { cut } else { format!("{cut}…") },
        }})
    };
    pull["commits"]["nodes"] = json!([
        commit(GONE, 21, &format!("{long}\n\nThey asked for it.")),
        commit(&GONE.replace('0', "f"), 20, "Say goodbye"),
    ]);
    checkout.github_has(&[&[pull]]);
    assert_eq!(sessions_of(&checkout.shown()), [(Some(7), vec![])]);
}

#[test]
fn a_commit_in_another_repository_is_no_work_on_a_branch_of_the_same_name_here() {
    let checkout = Checkout::new();
    let squash = checkout.commits(20, "Greet (#7)", &["greeting.txt"]);
    checkout.fetches();
    checkout.github_has(&[&[checkout.pull(7, 20, "greet", &squash, GONE)]]);
    let commits = |command: &str| {
        Session::default().runs(
            checkout.ago(21),
            command,
            "[greet 1a2b3c4] x\n 1 file changed",
        )
    };
    checkout.has_a_session(
        "elsewhere",
        "main",
        commits("cd ../other && git commit -m x"),
    );
    checkout.has_a_session(
        "elsewhere-too",
        "main",
        commits("git -C ../other commit -m x"),
    );
    checkout.has_a_session("here", "main", commits("cd ../repo && git commit -m x"));
    assert_eq!(
        sessions_of(&checkout.shown()),
        [(Some(7), vec![("here", "branch")])]
    );
}

#[test]
fn what_a_command_wrote_before_its_last_part_failed_counts_as_edited() {
    let checkout = Checkout::new();
    checkout.github_has(&[&[]]);
    for (hours, session, command, said) in [
        (
            3,
            "wrote-then-tested",
            "cat > a.rs <<'EOF'\nfn a() {}\nEOF\ncargo test",
            "Exit code 101",
        ),
        (
            4,
            "edited-then-tested",
            "sed -i s/a/b/ a.rs && cargo test",
            "Exit code 101",
        ),
        (5, "failed-to-edit", "sed -i s/a/b/ a.rs", "Exit code 2"),
        (
            6,
            "never-got-to-it",
            "cargo test && sed -i s/a/b/ a.rs",
            "Exit code 101",
        ),
    ] {
        let fails = Session::default().fails(checkout.ago(hours), command, said);
        checkout.has_a_session(session, "main", fails);
    }
    assert_eq!(
        unlinked(&checkout.shown()),
        [("wrote-then-tested", None), ("edited-then-tested", None)]
    );
}

#[test]
fn a_codex_session_is_on_the_branch_it_switched_to_and_no_longer_on_that_of_its_start() {
    let checkout = Checkout::new();
    git(&checkout.root(), &["branch", "mine"]);
    let squash = checkout.commits(10, "Greet (#7)", &["greeting.txt"]);
    checkout.fetches();
    checkout.github_has(&[&[checkout.pull(7, 10, "greet", &squash, GONE)]]);
    let edits = |hours: i64| checkout.changed_by_codex(hours, "other.txt");
    let switches = "git switch -c mine";
    let told = "Switched to a new branch 'mine'";
    for (session, lines) in [
        ("stayed", vec![edits(15)]),
        (
            "switched",
            vec![checkout.run_by_codex(20, switches, told), edits(14)],
        ),
        (
            "switched-silently",
            vec![
                checkout.run_by_codex(20, "git switch -qc mine", ""),
                edits(13),
            ],
        ),
        (
            "told-by-a-commit",
            vec![
                checkout.run_by_codex(20, "git commit -m x", "[mine 1a2b3c4] x"),
                edits(12),
            ],
        ),
        (
            "wrote-as-it-switched",
            vec![checkout.run_by_codex(11, "git switch -c mine && echo x > other.txt", told)],
        ),
    ] {
        checkout.codex_wrote(session, (session, "greet"), &lines);
    }
    let folder = checkout.at("codex").display().to_string();
    let shown = answers(checkout.asked(&["--json", "--transcripts", &folder]));
    assert_eq!(sessions_of(&shown), [(Some(7), vec![("stayed", "branch")])]);
    assert_eq!(
        unlinked(&shown),
        [
            ("wrote-as-it-switched", Some("mine")),
            ("told-by-a-commit", Some("mine")),
            ("switched-silently", None),
            ("switched", Some("mine"))
        ]
    );
}

fn ended_for_the_person(listed: &Value) -> Vec<(&str, &str, &str)> {
    let mut ended: Vec<_> = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|facts| {
            let of = |name: &str| facts["for_the_person"][name].as_str().unwrap();
            (
                facts["session"].as_str().unwrap(),
                of("answer"),
                of("reason"),
            )
        })
        .collect();
    ended.sort_unstable();
    ended
}

#[test]
fn a_later_message_or_an_interruption_leaves_a_merged_session_accepted() {
    let checkout = Checkout::new();
    let greeting = checkout.has_a_merged_change();
    let merged = Session::default()
        .writes(checkout.ago(210), &greeting, "hello Ada\n")
        .hears(checkout.ago(209), "[Request interrupted by user]")
        .hears(checkout.ago(208), "go on")
        .opens(checkout.ago(207), 7)
        .answers(checkout.ago(206), "Done.")
        .hears(checkout.ago(190), "no, that is wrong: now greet Bob too")
        .answers(checkout.ago(189), "Done.");
    checkout.has_a_session("merged", "greet", merged);
    assert_eq!(
        ended_for_the_person(&checkout.listed()),
        [("merged", "accepted", "landed")]
    );
    let shown = answers(checkout.facts(&["show", "merged", "--json"]));
    assert_eq!(shown["for_the_person"]["interruptions"], 1);
    assert_eq!(
        shown["for_the_person"]["changes"][0]["pull_request"],
        json!(7)
    );
    let words = String::from_utf8(succeeds(checkout.facts(&["show", "merged"])).stdout).unwrap();
    let said = "for the person: accepted: pull request #7 landed; interrupted once";
    assert!(words.contains(said), "{words}");
}

#[test]
fn only_a_refusal_with_a_reason_is_a_correction() {
    let checkout = Checkout::new();
    let greeting = checkout.has_a_merged_change();
    let from_the_app = format!("{WITH_A_REASON}[From the app, not the user: closed");
    let with_a_reason = format!("{WITH_A_REASON}look in the other folder");
    for (session, why) in [
        ("refused", " STOP what you are doing and wait."),
        ("refused-by-the-app", &from_the_app),
        ("refused-with-a-reason", &with_a_reason),
    ] {
        let wrote = Session::default()
            .edits(checkout.ago(210), &greeting)
            .meets_a_refusal(checkout.ago(210), why)
            .opens(checkout.ago(210), 7);
        checkout.has_a_session(session, "greet", wrote);
    }
    assert_eq!(
        ended_for_the_person(&checkout.listed()),
        [
            ("refused", "accepted", "landed"),
            ("refused-by-the-app", "accepted", "landed"),
            (
                "refused-with-a-reason",
                "corrected",
                "refused_with_a_reason"
            ),
        ]
    );
}

#[test]
fn a_session_is_corrected_by_another_that_changed_its_lines_before_the_merge_and_not_after() {
    let first = |checkout: &Checkout, file: &Path| {
        Session::default().writes(checkout.ago(220), file, "hello Ada\nhow are you\ngoodbye\n")
    };
    let corrected = ("first", "corrected", "lines_changed_by_another");
    let went_on = ("first", "not_known", "edited_later_by_another");
    let accepted = ("first", "accepted", "landed");
    for (hours, old, new, ended) in [
        (210, "how are you", "how do you do", corrected),
        (210, "goodbye", "goodbye\nsee you", went_on),
        (190, "how are you", "how do you do", accepted),
    ] {
        let checkout = Checkout::new();
        let greeting = checkout.has_a_merged_change();
        checkout.has_a_session("first", "greet", first(&checkout, &greeting));
        let then = Session::default()
            .runs(checkout.ago(215), "git switch greet", "Already on 'greet'")
            .replaces(checkout.ago(hours), &greeting, old, new);
        checkout.has_a_session("second", "greet", then);
        let listed = checkout.listed();
        assert_eq!(ended_for_the_person(&listed)[0], ended, "{hours} {new}");
        let by = &listed["sessions"].as_array().unwrap();
        let of_first = by.iter().find(|facts| facts["session"] == "first");
        let by = &of_first.unwrap()["for_the_person"]["session"];
        assert_eq!(by.as_str(), (ended != accepted).then_some("second"));
    }
}

#[test]
fn lines_changed_before_another_session_committed_them_are_corrected() {
    let checkout = Checkout::new();
    let commit = checkout.commits(200, "Say hello", &["hello.txt"]);
    checkout.fetches();
    checkout.github_has(&[&[]]);
    let hello = checkout.root().join("hello.txt");
    let first = Session::default().writes(checkout.ago(220), &hello, "hello Ada\ngoodbye\n");
    checkout.has_a_session("first", "main", first);
    let said = format!("[main {}] Say hello\n 1 file changed", &commit[..7]);
    let second = Session::default()
        .replaces(checkout.ago(210), &hello, "hello Ada", "hello Bob")
        .runs(checkout.ago(200), "git commit -am 'Say hello'", &said);
    checkout.has_a_session("second", "main", second);
    assert_eq!(
        ended_for_the_person(&checkout.listed()),
        [
            ("first", "corrected", "lines_changed_by_another"),
            ("second", "accepted", "landed"),
        ]
    );
}

#[test]
fn an_attempt_abandoned_on_another_branch_is_not_corrected_by_doing_it_anew_on_main() {
    let checkout = Checkout::new();
    let commit = checkout.commits_text(200, "Say hello", &[("hello.txt", "good day\n")]);
    checkout.fetches();
    checkout.github_has(&[&[]]);
    let hello = checkout.root().join("hello.txt");
    let first = Session::default().writes(checkout.ago(220), &hello, "hello Ada\ngoodbye\n");
    checkout.has_a_session("first", "try", first);
    let said = format!("[main {}] Say hello\n 1 file changed", &commit[..7]);
    let second = Session::default()
        .writes(checkout.ago(210), &hello, "good day\n")
        .runs(checkout.ago(200), "git commit -am 'Say hello'", &said);
    checkout.has_a_session("second", "main", second);
    assert_eq!(
        ended_for_the_person(&checkout.listed()),
        [
            ("first", "left_unfinished", "in_no_commit_a_week_later"),
            ("second", "accepted", "landed"),
        ]
    );
}

#[test]
fn a_later_edit_counts_whoever_committed_it_but_only_from_the_same_checkout_and_branch() {
    let went_on = ("first", "not_known", "edited_later_by_another");
    let accepted = ("first", "accepted", "landed");
    for (what, branch, folder, commits_another_file, ended) in [
        ("beside it", "main", "repo", false, went_on),
        ("linked to another change", "main", "repo", true, went_on),
        ("on another branch", "other", "repo", false, accepted),
        ("in another worktree", "main", "wt", false, accepted),
    ] {
        let checkout = Checkout::new();
        let root = checkout.root();
        git(&root, &["worktree", "add", "-q", "--detach", "../wt"]);
        let other = checkout.commits(205, "Say other", &["other.txt"]);
        let text = "hello Ada\nand Bob\n";
        let commit = checkout.commits_text(200, "Say hello", &[("hello.txt", text)]);
        checkout.fetches();
        checkout.github_has(&[&[]]);
        let said = |commit: &str| format!("[main {}] Say\n 1 file changed", &commit[..7]);
        let first = Session::default()
            .writes(checkout.ago(220), &root.join("hello.txt"), "hello Ada\n")
            .runs(checkout.ago(200), "git commit -am 'Say'", &said(&commit));
        checkout.has_a_session("first", "main", first);
        let hello = checkout.at(folder).join("hello.txt");
        let mut second = Session::default().replaces(
            checkout.ago(210),
            &hello,
            "hello Ada",
            "hello Ada\nand Bob",
        );
        if commits_another_file {
            second = second.runs(checkout.ago(205), "git commit -m 'Say'", &said(&other));
        }
        checkout.has_a_session("second", branch, second);
        assert_eq!(ended_for_the_person(&checkout.listed())[0], ended, "{what}");
    }
}

#[test]
fn a_fork_is_accepted_only_for_a_part_of_its_own() {
    let checkout = Checkout::new();
    let greeting = checkout.has_a_merged_change();
    let parent = || {
        let wrote = Session::default().writes(checkout.ago(220), &greeting, "hello Ada\n");
        let said = format!("[greet {}] Work\n 1 file changed", &GONE[..7]);
        wrote
            .runs(checkout.ago(219), "git commit -am Work", &said)
            .opens(checkout.ago(218), 7)
    };
    checkout.has_a_session("parent", "greet", parent());
    let asked = parent()
        .forked("parent")
        .hears(checkout.ago(210), "what is this?")
        .answers(checkout.ago(210), "A greeting.");
    checkout.has_a_session("fork-that-asked", "greet", asked);
    let opened = parent().forked("parent").opens(checkout.ago(210), 7);
    checkout.has_a_session("fork-that-opened-it", "greet", opened);
    assert_eq!(
        ended_for_the_person(&checkout.listed()),
        [
            ("fork-that-asked", "not_known", "edited_nothing"),
            ("fork-that-opened-it", "accepted", "landed"),
            ("parent", "accepted", "landed"),
        ]
    );
}

#[test]
fn a_later_commit_to_a_file_written_in_the_shell_does_not_show_that_it_holds_the_work() {
    let checkout = Checkout::new();
    let root = checkout.root();
    let writes = "cat > gone.txt <<'EOF'\nwork\nEOF";
    let in_the_shell = || Session::default().runs(checkout.ago(201), writes, "");
    for branch in ["deleted", "kept"] {
        git(&root, &["switch", "-q", "-c", branch]);
        let commit = checkout.commits(200, branch, &["gone.txt"]);
        git(&root, &["switch", "-q", "main"]);
        let said = format!("[{branch} {}] {branch}", &commit[..7]);
        let wrote = in_the_shell().runs(checkout.ago(200), "git commit -am work", &said);
        checkout.has_a_session(branch, branch, wrote);
    }
    git(&root, &["branch", "-q", "-D", "deleted"]);
    let writes_and_is_told_of = |session: &str, file: &str, commit: &str| {
        let said = format!("[{session} {}] work", &commit[..7]);
        let wrote = Session::default()
            .runs(checkout.ago(201), &format!("echo work > {file}"), "")
            .runs(checkout.ago(200), "git commit -am work", &said);
        checkout.has_a_session(session, session, wrote);
    };
    for (session, file) in [("rebased", "rebased.txt"), ("squashed", "squashed.txt")] {
        git(&root, &["switch", "-q", "-c", session]);
        let commit = checkout.commits_text(200, "work", &[(file, "hello Ada\nand Bob\n")]);
        git(&root, &["switch", "-q", "main"]);
        writes_and_is_told_of(session, file, &commit);
    }
    writes_and_is_told_of("told-of-one-that-is-gone", "gone.txt", GONE);
    checkout.git_at(160, &["merge", "-q", "--squash", "squashed"]);
    checkout.git_at(160, &["commit", "-q", "-m", "Greet (#7)"]);
    git(&root, &["branch", "-q", "-D", "squashed"]);
    checkout.commits(150, "Another text", &["gone.txt"]);
    checkout.git_at(140, &["rebase", "-q", "main", "rebased"]);
    git(&root, &["switch", "-q", "main"]);
    checkout.fetches();
    checkout.has_a_session("told-of-no-commit", "main", in_the_shell());
    let draft = root.join("draft.txt");
    let beside = in_the_shell().writes(checkout.ago(201), &draft, "a draft\n");
    checkout.has_a_session("beside-known-lines", "main", beside);
    let untouched = Session::default().runs(checkout.ago(201), "echo x > never.txt", "");
    checkout.has_a_session("in-no-commit-at-all", "main", untouched);
    let unfinished = |session| (session, "left_unfinished", "in_no_commit_a_week_later");
    let held = |session| {
        let why = "in_a_commit_that_is_linked_to_no_change";
        (session, "not_known", why)
    };
    assert_eq!(
        ended_for_the_person(&checkout.listed()),
        [
            unfinished("beside-known-lines"),
            unfinished("deleted"),
            unfinished("in-no-commit-at-all"),
            held("kept"),
            held("rebased"),
            held("squashed"),
            ("told-of-no-commit", "not_known", "its_lines_are_not_known"),
            (
                "told-of-one-that-is-gone",
                "not_known",
                "its_lines_are_not_known"
            ),
        ]
    );
}

#[test]
fn a_commit_that_only_a_ref_of_wf_or_a_stash_keeps_holds_no_work() {
    let checkout = Checkout::new();
    let root = checkout.root();
    checkout.github_has(&[&[]]);
    git(&root, &["switch", "-q", "-c", "deleted"]);
    let commit = checkout.commits(200, "work", &["gone.txt"]);
    git(&root, &["switch", "-q", "main"]);
    git(&root, &["update-ref", "refs/wf/candidate/1", &commit]);
    git(&root, &["branch", "-q", "-D", "deleted"]);
    std::fs::write(root.join("seed.txt"), "stashed").unwrap();
    checkout.git_at(199, &["stash", "-q"]);
    for (session, file, text) in [
        ("deleted", "gone.txt", "work"),
        ("stashed", "seed.txt", "stashed"),
    ] {
        let wrote = Session::default().writes(checkout.ago(201), &root.join(file), text);
        checkout.has_a_session(session, "deleted", wrote);
    }
    assert_eq!(
        ended_for_the_person(&checkout.listed()),
        [
            ("deleted", "left_unfinished", "in_no_commit_a_week_later"),
            ("stashed", "left_unfinished", "in_no_commit_a_week_later"),
        ]
    );
}

#[test]
fn edits_that_no_commit_still_holds_after_a_week_are_left_unfinished() {
    let checkout = Checkout::new();
    let root = checkout.root();
    checkout.github_has(&[&[]]);
    for (branch, file) in [("deleted", "gone.txt"), ("kept", "kept.txt")] {
        git(&root, &["switch", "-q", "-c", branch]);
        let work = format!("work on {file}");
        let commit = checkout.commits(200, &work, &[file]);
        git(&root, &["switch", "-q", "main"]);
        let said = format!("[{branch} {}] {work}", &commit[..7]);
        let wrote = Session::default()
            .writes(checkout.ago(201), &root.join(file), &work)
            .runs(
                checkout.ago(200),
                &format!("git commit -am '{work}'"),
                &said,
            );
        checkout.has_a_session(branch, branch, wrote);
    }
    git(&root, &["branch", "-q", "-D", "deleted"]);
    checkout.commits(150, "Another text", &["gone.txt"]);
    checkout.fetches();
    let draft = root.join("draft.txt");
    for (session, hours) in [("never-committed", 200), ("this-week", 100), ("today", 2)] {
        let wrote = Session::default().writes(checkout.ago(hours), &draft, "a draft");
        checkout.has_a_session(session, "main", wrote);
    }
    let asked = Session::default()
        .hears(checkout.ago(200), "what is this?")
        .answers(checkout.ago(200), "A greeting.");
    checkout.has_a_session("only-answered", "main", asked);
    let listed = checkout.listed();
    assert_eq!(
        ended_for_the_person(&listed),
        [
            ("deleted", "left_unfinished", "in_no_commit_a_week_later"),
            (
                "kept",
                "not_known",
                "in_a_commit_that_is_linked_to_no_change"
            ),
            (
                "never-committed",
                "left_unfinished",
                "in_no_commit_a_week_later"
            ),
            ("only-answered", "not_known", "edited_nothing"),
            ("this-week", "too_early_to_say", "edited_within_a_week"),
            ("today", "too_early_to_say", "ran_within_a_day"),
        ]
    );
    let weeks = listed["weeks"].as_array().unwrap();
    let counts = |week: &Value| {
        [
            "sessions",
            "accepted",
            "corrected",
            "left_unfinished",
            "not_known",
            "too_early_to_say",
        ]
        .map(|name| week[name].as_u64().unwrap())
    };
    let counted: Vec<_> = weeks.iter().map(counts).collect();
    assert_eq!(counted, [[2, 0, 0, 0, 0, 2], [4, 0, 0, 2, 2, 0]]);
}

#[test]
fn a_session_of_today_is_too_early_to_say_though_its_change_was_merged() {
    let checkout = Checkout::new();
    let squash = checkout.commits(2, "Greet (#7)", &["greeting.txt"]);
    checkout.fetches();
    checkout.github_has(&[&[checkout.pull(7, 2, "greet", &squash, GONE)]]);
    let opens = Session::default().opens(checkout.ago(3), 7);
    checkout.has_a_session("today", "greet", opens);
    assert_eq!(
        ended_for_the_person(&checkout.listed()),
        [("today", "too_early_to_say", "ran_within_a_day")]
    );
}
