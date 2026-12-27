#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod newer_build;

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

use newer_build::MovedStore;
use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const SESSION: &str = "0193b3c4-asks-for-a-review";
const PURPOSE: &str = "Greet the reader by name.";
const ASKS_FOR_A_FIX: &str = r#"$WF_SUBMIT --outcome fix --finding "greeting.txt: it greets nobody" --finding "greeting.txt: it does not end with a mark""#;
const PASSES: &str = r#"$WF_SUBMIT --outcome pass --report "read greeting.txt""#;
const SETTLES_BOTH: &str = r#"$WF_SUBMIT --outcome pass --report "read it" --answer "1: settled: it greets the reader" --answer "2: settled: it ends with a mark""#;
const SETTLES_THE_FIRST: &str = r#"$WF_SUBMIT --outcome fix --answer "1: settled: it greets the reader" --answer "2: still_open: the mark is missing""#;
const SET_BY_AGENT_APPS: &[&str] = &[
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDECODE",
    "CODEX_THREAD_ID",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "COPILOT_CLI",
    "CURSOR_AGENT",
    "GEMINI_CLI",
    "OPENCODE",
    "AI_AGENT",
];
const SAYS_NOTHING: &str = "true";

struct Checkout {
    dir: tempfile::TempDir,
    root: PathBuf,
}

impl Checkout {
    fn with_a_change(reviewer_does: &str) -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let checkout = Checkout { dir, root };
        checkout.git(&["init", "-q", "-b", "main"]);
        checkout.writes(".gitignore", ".wf\n");
        checkout.writes("greeting.txt", "good day\n");
        checkout.commits("base");
        checkout.git(&["checkout", "-q", "-b", "greets"]);
        checkout.writes("committed.txt", "committed on the branch\n");
        checkout.commits("the first half");
        checkout.writes("greeting.txt", "hello\n");
        checkout.writes("untracked.txt", "not added yet\n");
        checkout.reviewer_does(reviewer_does);
        checkout
    }

    fn reviewer_does(&self, script: &str) {
        let out = self.dir.path().display();
        let held = test_services::wait_in_sh!(until r#"! test -e "$out/hold""#, "the test to let the reviewer go on");
        std::fs::write(
            self.told("reviewer.sh"),
            format!(
                "out='{out}'\necho run >> \"$out/runs\"\ncp \"$WF_PROMPT_FILE\" \"$out/prompt\"\ncp greeting.txt \"$out/read\"\necho \"$WF_REVIEW\" > \"$out/review\"\n{held}\n{script}\n"
            ),
        )
        .unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false", "--no-optional-locks"])
            .args(args)
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commits(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn writes(&self, path: &str, content: &str) {
        std::fs::write(self.root.join(path), content).unwrap();
    }

    fn told(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn heard(&self, name: &str) -> String {
        std::fs::read_to_string(self.told(name)).unwrap_or_default()
    }

    fn holds_the_reviewer(&self) {
        std::fs::write(self.told("hold"), "").unwrap();
    }

    fn lets_the_reviewer_go_on(&self) {
        std::fs::remove_file(self.told("hold")).unwrap();
    }

    fn waits_for_reviewers(&self, started: usize) {
        test_services::until("the reviewer to read its files", || {
            self.reviewers() == started && self.heard("review").ends_with('\n')
        });
    }

    fn reviewers(&self) -> usize {
        self.heard("runs").lines().count()
    }

    fn tree(&self) -> String {
        let index = self.told("index");
        let _ = std::fs::remove_file(&index);
        let run = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .env("GIT_INDEX_FILE", &index)
                .current_dir(&self.root)
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        run(&["add", "-A"]);
        run(&["write-tree"])
    }

    fn copies(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.root.join(".wf/owner-copies"))
            .map(|found| found.map(|entry| entry.unwrap().path()).collect())
            .unwrap_or_default()
    }

    fn reviews(&self) -> Vec<(String, Option<String>, Option<String>, String)> {
        let store = rusqlite::Connection::open(self.root.join(".wf/state.db")).unwrap();
        store
            .prepare("SELECT state, verdict, said, files FROM asked_review ORDER BY id")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn states(&self) -> Vec<String> {
        self.reviews().into_iter().map(|review| review.0).collect()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(FACTORY, self.dir.path());
        command
            .args(args)
            .current_dir(&self.root)
            .env("XDG_CONFIG_HOME", self.told("config"))
            .env("TOOL_FACTORY_REVIEWER", self.told("reviewer.sh"))
            .env("WF_USAGE_FILE", self.told("usage.json"))
            .env("CLAUDE_CODE_SESSION_ID", SESSION);
        for unset in [
            "WF_STATE_DIR",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "WF_REVIEW",
            "T3CODE_THREAD_ID",
        ] {
            command.env_remove(unset);
        }
        command
    }

    fn factory(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn mcp(&self) -> Mcp {
        Mcp::of(&mut self.command(&["mcp"]))
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.told("hold"));
        if !self.root.join(".wf/state.db").exists() {
            return;
        }
        let listed = self.factory(&["--json", "job", "list"]);
        let jobs: Vec<Value> = serde_json::from_slice(&listed.stdout).unwrap_or_default();
        for job in jobs {
            let id = job["id"].to_string();
            self.factory(&["job", "stop", &id]);
            self.factory(&["job", "wait", &id, "--timeout", "15s"]);
        }
        self.factory(&["job", "sweep"]);
    }
}

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Mcp {
    fn of(command: &mut Command) -> Mcp {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut mcp = Mcp {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        };
        mcp.request("initialize", json!({}));
        mcp
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let stdin = self.stdin.as_mut().unwrap();
        let asked = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(stdin, "{asked}").unwrap();
        stdin.flush().unwrap();
        loop {
            let mut line = String::new();
            self.stdout.read_line(&mut line).unwrap();
            let reply: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"));
            if reply["method"] != "notifications/tools/list_changed" {
                return reply;
            }
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> (bool, String) {
        let reply = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        let result = &reply["result"];
        let refused = result["isError"]
            .as_bool()
            .unwrap_or_else(|| panic!("{reply}"));
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (refused, text)
    }

    fn asks(&mut self, arguments: Value) -> String {
        let (refused, text) = self.call("ask_review", arguments);
        assert!(!refused, "{text}");
        text
    }

    fn is_refused(&mut self, arguments: Value) -> String {
        let (refused, text) = self.call("ask_review", arguments);
        assert!(refused, "{text}");
        text
    }

    fn tools(&mut self) -> Vec<String> {
        let listed = self.request("tools/list", json!({}));
        let tools = listed["result"]["tools"].as_array().unwrap();
        let names = tools.iter().map(|tool| tool["name"].as_str().unwrap());
        names.map(str::to_owned).collect()
    }

    fn end_session(mut self) {
        drop(self.stdin.take());
        assert!(self.child.wait().unwrap().success());
    }

    fn kill_server(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn asked() -> Value {
    json!({"change_is_for": PURPOSE, "wait_seconds": 120})
}

fn at_once() -> Value {
    json!({"change_is_for": PURPOSE, "wait_seconds": 0})
}

fn over_again() -> Value {
    json!({"change_is_for": PURPOSE, "wait_seconds": 120, "restart": true})
}

#[expect(
    clippy::disallowed_methods,
    reason = "the factory reads the usage file against the wall clock"
)]
fn wall_clock() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

fn usage_read(path: &Path, used_percent: u32) -> jiff::Timestamp {
    let now = wall_clock();
    let resets_at = now + jiff::SignedDuration::from_hours(2);
    let read = json!({"five_hour": {
        "used_percent": used_percent, "resets_at": resets_at.to_string(), "read_at": now.to_string()
    }});
    std::fs::write(path, read.to_string()).unwrap();
    resets_at
}

#[test]
fn a_review_asked_for_by_hand_runs_gh_with_the_session_sign_in() {
    let checkout = Checkout::with_a_change(&format!(
        "test -z \"$GH_TOKEN\" && gh api user > \"$out/login\"\n{PASSES}"
    ));
    let config = checkout.told("config");
    std::fs::create_dir_all(config.join("wf")).unwrap();
    let token = checkout.told("token");
    os::write_program(&token, "#!/bin/sh\necho synthetic-ticket-\"$1\"\n").unwrap();
    std::fs::write(
        config.join("wf/github.toml"),
        format!(
            "[tool-factory]\nfactory = [{token:?}, \"write\"]\nsession = [{token:?}, \"read\"]\n"
        ),
    )
    .unwrap();
    os::write_program(
        checkout.told("gh"),
        "#!/bin/sh\ntest \"$GH_TOKEN\" = synthetic-ticket-read && echo reader\n",
    )
    .unwrap();
    let path = format!(
        "{}:{}",
        checkout.dir.path().display(),
        std::env::var("PATH").unwrap()
    );
    let mut mcp = Mcp::of(
        checkout
            .command(&["mcp"])
            .env("XDG_CONFIG_HOME", config)
            .env("PATH", path)
            .env_remove("GH_TOKEN"),
    );
    mcp.asks(asked());
    assert_eq!(
        checkout.heard("login"),
        "reader\n",
        "use the session PATH for the reviewer's shell and give the token only to gh"
    );
}

#[test]
fn a_reviewer_that_asks_for_a_fix_gives_its_findings_and_the_store_has_them_with_their_tree() {
    let checkout = Checkout::with_a_change(ASKS_FOR_A_FIX);
    let before = (checkout.tree(), checkout.git(&["status", "--porcelain"]));
    let mut mcp = checkout.mcp();
    let said = mcp.asks(asked());
    assert!(said.starts_with("The review asks for a fix."), "{said}");
    assert!(
        said.contains("- Finding 1, greeting.txt (open): it greets nobody"),
        "{said}"
    );
    assert!(
        said.contains("- Finding 2, greeting.txt (open): it does not end with a mark"),
        "{said}"
    );
    assert!(said.contains("about the files as they stand"), "{said}");

    let [(state, verdict, findings, files)] = &checkout.reviews()[..] else {
        panic!("{:?}", checkout.reviews());
    };
    assert_eq!(
        (state.as_str(), verdict.as_deref()),
        ("counted", Some("fix"))
    );
    assert!(findings.as_ref().unwrap().contains("greets nobody"));
    assert_eq!(*files, before.0);
    assert!(said.contains(files.as_str()), "{said}");

    let prompt = checkout.heard("prompt");
    for part in [
        "Look for a greeting that greets nobody.",
        PURPOSE,
        "+hello",
        "+committed on the branch",
        "+not added yet",
        "submit-review --review 1",
    ] {
        assert!(prompt.contains(part), "no {part:?} in {prompt}");
    }
    let after = (checkout.tree(), checkout.git(&["status", "--porcelain"]));
    assert_eq!(after, before);
    assert_eq!(checkout.copies(), Vec::<PathBuf>::new());
    assert_eq!(checkout.git(&["worktree", "list"]).lines().count(), 1);
}

#[test]
fn after_an_edit_the_verdict_is_about_earlier_files_until_the_new_ones_are_reviewed() {
    let checkout = Checkout::with_a_change(ASKS_FOR_A_FIX);
    checkout.holds_the_reviewer();
    let mut mcp = checkout.mcp();
    let running = mcp.asks(at_once());
    assert!(running.contains("still running"), "{running}");
    checkout.waits_for_reviewers(1);
    checkout.writes("greeting.txt", "hello, reader!\n");
    let running = mcp.asks(at_once());
    assert!(
        running.contains("The files have changed since"),
        "{running}"
    );
    checkout.lets_the_reviewer_go_on();

    let said = mcp.asks(asked());
    assert!(said.contains("about earlier files"), "{said}");
    assert!(said.contains("it greets nobody"), "{said}");
    assert_eq!(checkout.heard("read"), "hello\n");
    let last = mcp.asks(json!({}));
    assert!(last.contains("about earlier files"), "{last}");
    assert_eq!(checkout.reviewers(), 1);

    checkout.reviewer_does(SETTLES_BOTH);
    let said = mcp.asks(asked());
    assert!(said.starts_with("The review passed the change."), "{said}");
    assert!(said.contains("about the files as they stand"), "{said}");
    assert!(said.contains("Settled by review 2:"), "{said}");
    assert_eq!(checkout.heard("read"), "hello, reader!\n");
    assert_eq!(checkout.reviewers(), 2);
}

#[test]
fn a_reviewer_that_writes_into_its_tree_gives_no_verdict_and_the_sessions_own_edits_do_not_count() {
    let checkout = Checkout::with_a_change(&format!("echo more >> greeting.txt\n{PASSES}"));
    let mut mcp = checkout.mcp();
    let said = mcp.asks(asked());
    assert!(said.starts_with("The review gave no verdict"), "{said}");
    assert!(
        said.contains("the reviewer changed its work tree"),
        "{said}"
    );
    let reviews = checkout.reviews();
    assert_eq!(reviews[0].0, "no_verdict");
    assert_eq!((&reviews[0].1, &reviews[0].2), (&None, &None));
    assert_eq!(checkout.copies(), Vec::<PathBuf>::new());

    checkout.reviewer_does(PASSES);
    checkout.holds_the_reviewer();
    mcp.asks(at_once());
    checkout.waits_for_reviewers(2);
    checkout.writes("written_by_the_session.txt", "meanwhile\n");
    checkout.lets_the_reviewer_go_on();
    let said = mcp.asks(asked());
    assert!(said.starts_with("The review passed the change."), "{said}");
}

#[test]
fn no_reviewer_starts_while_the_workers_plan_is_paused_and_the_answer_says_until_when() {
    let checkout = Checkout::with_a_change(PASSES);
    let usage = checkout.told("usage.json");
    let resets_at = usage_read(&usage, 95);
    let mut mcp = checkout.mcp();
    let said = mcp.is_refused(asked());
    assert!(said.starts_with("No review has started"), "{said}");
    assert!(said.contains(&format!("until {resets_at}")), "{said}");
    assert_eq!(checkout.reviewers(), 0);
    assert_eq!(checkout.reviews(), []);
    assert_eq!(checkout.copies(), Vec::<PathBuf>::new());

    usage_read(&usage, 50);
    let said = mcp.asks(asked());
    assert!(said.starts_with("The review passed the change."), "{said}");
}

#[test]
fn a_reviewer_that_hits_its_plans_limit_gives_no_verdict_and_the_next_review_waits_for_it() {
    let checkout = Checkout::with_a_change("echo the usage limit is reached; exit 1");
    let mut mcp = checkout.mcp();
    let said = mcp.asks(asked());
    assert!(said.contains("the usage limit is reached"), "{said}");
    let said = mcp.is_refused(asked());
    assert!(said.contains("the reviewer's plan is paused"), "{said}");
    assert_eq!(checkout.reviewers(), 1);
}

#[test]
fn a_limit_hit_while_no_server_ran_or_before_a_restart_is_named_and_holds_the_next_review() {
    let checkout = Checkout::with_a_change("echo the usage limit is reached; exit 1");
    let starts = |mcp: &mut Mcp, nth: usize| {
        checkout.holds_the_reviewer();
        mcp.asks(at_once());
        checkout.waits_for_reviewers(nth);
    };
    let ends = |nth: usize| {
        checkout.lets_the_reviewer_go_on();
        checkout.factory(&["job", "wait", &nth.to_string()]);
    };
    let mut killed = checkout.mcp();
    starts(&mut killed, 1);
    killed.kill_server();
    ends(1);

    let mut next = checkout.mcp();
    let said = next.asks(json!({}));
    assert!(said.contains("the usage limit is reached"), "{said}");
    let said = next.is_refused(asked());
    assert!(said.contains("the reviewer's plan is paused"), "{said}");
    assert_eq!(checkout.reviewers(), 1);

    std::fs::remove_file(checkout.told("usage.json")).unwrap();
    starts(&mut next, 2);
    ends(2);
    let said = next.is_refused(over_again());
    assert!(said.contains("the reviewer's plan is paused"), "{said}");
    assert_eq!(checkout.reviewers(), 2);
}

#[test]
fn a_limit_hit_in_a_killed_sessions_review_is_read_when_another_asks_what_failed_before() {
    let checkout = Checkout::with_a_change("echo the usage limit is reached; exit 1");
    let mut other = Mcp::of(
        checkout
            .command(&["mcp"])
            .env("CLAUDE_CODE_SESSION_ID", "0193b3c4-another"),
    );
    checkout.holds_the_reviewer();
    let mut killed = checkout.mcp();
    killed.asks(at_once());
    checkout.waits_for_reviewers(1);
    killed.kill_server();
    checkout.lets_the_reviewer_go_on();
    checkout.factory(&["job", "wait", "1"]);
    assert_eq!(checkout.states(), ["reading"]);

    let (_, said) = other.call("failed_before", json!({"check": "has_notes"}));
    assert_eq!(checkout.states(), ["no_verdict"], "{said}");
    let said = other.is_refused(asked());
    assert!(said.contains("the reviewer's plan is paused"), "{said}");
    assert_eq!(checkout.reviewers(), 1);
}

#[test]
fn a_factory_that_does_not_offer_reviews_has_no_such_tool() {
    let checkout = Checkout::with_a_change(PASSES);
    let without = &mut checkout.command(&["mcp"]);
    let tools = Mcp::of(without.env_remove("TOOL_FACTORY_REVIEWER")).tools();
    assert!(!tools.contains(&String::from("ask_review")), "{tools:?}");
    let tools = checkout.mcp().tools();
    assert!(tools.contains(&String::from("ask_review")), "{tools:?}");
}

#[test]
fn a_session_has_one_review_at_a_time_and_a_restart_gives_up_the_one_under_way() {
    let checkout = Checkout::with_a_change(PASSES);
    checkout.holds_the_reviewer();
    let mut mcp = checkout.mcp();
    mcp.asks(at_once());
    checkout.waits_for_reviewers(1);
    let other = json!({"change_is_for": "Something else.", "wait_seconds": 0});
    assert!(mcp.asks(other).contains("still running"));
    assert_eq!(checkout.states(), ["reading"]);

    checkout.lets_the_reviewer_go_on();
    checkout.reviewer_does(ASKS_FOR_A_FIX);
    let said = mcp.asks(over_again());
    assert!(!said.contains("given before"), "{said}");
    assert_eq!(checkout.states().len(), 2);

    let again = mcp.asks(asked());
    assert!(again.contains("It was given before"), "{again}");
    assert_eq!(checkout.states().len(), 2);
    mcp.asks(over_again());
    assert_eq!(checkout.states().len(), 3);
}

#[test]
fn there_is_nothing_to_review_without_a_change_or_a_purpose() {
    let checkout = Checkout::with_a_change(PASSES);
    let mut mcp = checkout.mcp();
    assert!(mcp.is_refused(json!({})).contains("has no review yet"));
    for (arguments, why) in [
        (json!({"change_is_for": " "}), "change_is_for is blank"),
        (json!({"restart": true}), "say in change_is_for"),
        (json!({"wait_seconds": 1201}), "past the most a call waits"),
    ] {
        let said = mcp.is_refused(arguments);
        assert!(said.contains(why), "{said}");
    }
    checkout.git(&["checkout", "-q", "-f", "main"]);
    std::fs::remove_file(checkout.root.join("untracked.txt")).unwrap();
    let said = mcp.is_refused(asked());
    assert!(said.contains("there is no change to read"), "{said}");
    assert_eq!(checkout.reviews(), []);
}

#[test]
fn a_server_that_takes_the_session_over_answers_with_the_review_the_last_one_started() {
    let checkout = Checkout::with_a_change(ASKS_FOR_A_FIX);
    checkout.holds_the_reviewer();
    let mut killed = checkout.mcp();
    killed.asks(at_once());
    checkout.waits_for_reviewers(1);
    killed.kill_server();
    let mut next = checkout.mcp();
    assert!(next.asks(at_once()).contains("still running"));
    let store = MovedStore::of(&checkout.root.join(".wf"));
    store.has_a_newer_build();
    store.moves();
    assert!(next.asks(at_once()).contains("still running"));
    checkout.lets_the_reviewer_go_on();
    let said = next.asks(asked());
    assert!(said.starts_with("The review"), "{said}");
    assert_eq!(checkout.reviewers(), 1);
    assert_eq!(checkout.copies(), Vec::<PathBuf>::new());
}

#[test]
fn a_verdict_handed_in_while_no_server_ran_is_told_by_the_next_and_a_changed_tree_still_voids_it() {
    for (does, state, told) in [
        (PASSES.to_owned(), "counted", "The review passed"),
        (
            format!("echo more >> greeting.txt\n{PASSES}"),
            "no_verdict",
            "the reviewer changed its work tree",
        ),
    ] {
        let checkout = Checkout::with_a_change(&does);
        checkout.holds_the_reviewer();
        let mut killed = checkout.mcp();
        killed.asks(at_once());
        checkout.waits_for_reviewers(1);
        killed.kill_server();
        checkout.lets_the_reviewer_go_on();
        assert!(checkout.factory(&["job", "wait", "1"]).status.success());
        let mut next = checkout.mcp();
        let said = next.asks(json!({}));
        assert!(said.contains(told), "{said}");
        assert_eq!(checkout.states(), [state]);
        assert_eq!(checkout.copies(), Vec::<PathBuf>::new());
    }
}

#[test]
fn a_session_that_ends_ends_its_review_and_removes_the_copy() {
    ends_session_during_review(Checkout::with_a_change(PASSES));
}

#[test]
fn session_cleanup_also_ends_the_review_under_the_supervisor() {
    let checkout = Checkout::with_a_change(PASSES);
    std::fs::create_dir_all(checkout.told("config/wf")).unwrap();
    std::fs::write(
        checkout.told("config/wf/machine.toml"),
        "job_runner = \"supervisor\"\n",
    )
    .unwrap();
    ends_session_during_review(checkout);
}

fn ends_session_during_review(checkout: Checkout) {
    checkout.holds_the_reviewer();
    let mut mcp = checkout.mcp();
    mcp.asks(at_once());
    checkout.waits_for_reviewers(1);
    mcp.end_session();
    test_services::until("the review to be set aside and its copy removed", || {
        checkout.states() == ["no_verdict"] && checkout.copies().is_empty()
    });
}

#[test]
fn a_reviewer_that_speaks_mcp_has_one_tool_and_its_submit_counts_only_while_the_review_is_open() {
    let checkout = Checkout::with_a_change(SAYS_NOTHING);
    checkout.holds_the_reviewer();
    let mut mcp = checkout.mcp();
    mcp.asks(at_once());
    checkout.waits_for_reviewers(1);
    let mut reviewer = Mcp::of(&mut checkout.command(&["mcp", "--review", "1"]));
    assert_eq!(reviewer.tools(), ["submit"]);
    let (refused, said) = reviewer.call("submit", json!({"outcome": "fix"}));
    assert!(refused && said.contains("fix asks for something"), "{said}");
    let (refused, said) = reviewer.call("submit", json!({"outcome": "done", "report": "x"}));
    assert!(refused && said.contains("one of pass or fix"), "{said}");
    let finding = json!({"file": "greeting.txt", "finding": "greets nobody"});
    let fix = json!({"outcome": "fix", "findings": [finding]});
    let (refused, said) = reviewer.call("submit", fix.clone());
    assert!(!refused, "{said}");
    checkout.lets_the_reviewer_go_on();
    let said = mcp.asks(asked());
    assert!(said.contains("greets nobody"), "{said}");
    let (refused, said) = reviewer.call("submit", fix);
    assert!(refused && said.contains("is over"), "{said}");
}

#[test]
fn findings_outlive_a_commit_a_killed_server_and_the_session_until_a_review_or_a_person_settles_them()
 {
    let checkout = Checkout::with_a_change(ASKS_FOR_A_FIX);
    let mut killed = checkout.mcp();
    killed.asks(asked());
    checkout.writes("greeting.txt", "hello, reader\n");
    let claims = json!({"claims": [
        {"number": 1, "claim": "fixed", "reason": "it names the reader"},
        {"number": 2, "claim": "disputed", "reason": "a greeting needs no mark"},
    ]});
    let (refused, said) = killed.call("review_findings", claims);
    assert!(!refused, "{said}");
    assert!(
        said.contains("Finding 1, greeting.txt (claimed fixed"),
        "{said}"
    );
    checkout.commits("greets the reader");
    killed.kill_server();

    let another = || {
        Mcp::of(
            checkout
                .command(&["mcp"])
                .env("CLAUDE_CODE_SESSION_ID", "0193b3c4-another"),
        )
    };
    checkout.reviewer_does(SETTLES_THE_FIRST);
    let mut next = another();
    let (_, listed) = next.call("review_findings", json!({}));
    assert_eq!(listed.matches("- Finding ").count(), 2, "{listed}");
    let said = next.asks(asked());
    let (left, settled) = said.split_once("Settled by review 2:").unwrap();
    for (part, words) in [
        (left, "- Finding 2, greeting.txt (open)"),
        (left, "The session disputed it: a greeting needs no mark"),
        (left, "Review 2 left it open: the mark is missing"),
        (settled, "- Finding 1, greeting.txt (settled)"),
        (settled, "The session said it is fixed: it names the reader"),
        (settled, "Review 2 settled it: it greets the reader"),
    ] {
        assert!(part.contains(words), "no {words:?} in {said}");
    }
    let prompt = checkout.heard("prompt");
    let first = prompt.find("- Finding 1, greeting.txt").unwrap();
    let since = prompt.find("## What changed since that review").unwrap();
    assert!(first < since, "{prompt}");
    assert!(prompt.contains("-hello\n+hello, reader"), "{prompt}");

    let settle = ["settle-finding", "2", "the", "mark", "can", "wait"];
    let by_a_session = checkout.factory(&settle);
    assert_eq!(by_a_session.status.code(), Some(1), "{by_a_session:?}");
    let why = String::from_utf8_lossy(&by_a_session.stderr).into_owned();
    assert!(why.contains("CLAUDE_CODE_SESSION_ID is set here"), "{why}");
    let by_a_person = |args: &[&str]| {
        let mut command = checkout.command(args);
        for name in SET_BY_AGENT_APPS {
            command.env_remove(name);
        }
        let ran = command.output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    };
    let listed: Value = serde_json::from_str(&by_a_person(&["--json", "review-findings"])).unwrap();
    assert_eq!(listed["findings"][0]["number"], 2, "{listed}");
    assert_eq!(listed["findings"][0]["state"], "open", "{listed}");
    let settled = by_a_person(&settle);
    assert!(
        settled.contains("A person settled it: the mark can wait"),
        "{settled}"
    );
    assert!(by_a_person(&["review-findings"]).contains("No review left a finding"));
}
