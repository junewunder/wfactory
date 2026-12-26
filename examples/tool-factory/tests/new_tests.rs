#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod newer_build;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use newer_build::MovedStore;
use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_tool-factory");
const LOOKS: usize = 300;
const BETWEEN_LOOKS: Duration = Duration::from_millis(100);
const OLD: &str = "fn answer() -> u8 { 1 }\n";
const FIXED: &str = "fn answer() -> u8 { 2 }\n";
const TIED: &str = "#[test]\nfn tied() { assert_eq!(answer(), 2); }\n";
const UNRELATED: &str = "#[test]\nfn unrelated() {}\n";
const TIED_AND_UNRELATED_READ: &str = "src/lib.rs: tests::tied: fails without the change\nsrc/lib.rs: tests::unrelated: passes either way\n";

struct Checkout {
    dir: tempfile::TempDir,
    root: PathBuf,
}

impl Checkout {
    fn new() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("src")).unwrap();
        let checkout = Checkout { dir, root };
        checkout.git(&["init", "-q", "-b", "main"]);
        checkout.writes(".gitignore", ".wf\nprepared.txt\n");
        checkout.writes("src/lib.rs", OLD);
        checkout.writes("notes.txt", "one\n");
        checkout.writes(
            "tests.sh",
            &format!(
                r#"out='{}'
echo run >> "$out/runs"
test -e prepared.txt || exit 3
if grep -q '{{ 1 }}' src/lib.rs && test -e "$out/hold"; then touch "$out/second"; {}; fi
result() {{
    grep -q "fn $1()" src/lib.rs || return 0
    [ "$1" = tied ] && ! grep -q '{{ 2 }}' src/lib.rs && {{ echo "test tests::$1 ... FAILED"; return 0; }}
    echo "test tests::$1 ... ok"
}}
result tied
result unrelated
"#,
                checkout.dir.path().display(),
                test_services::wait_in_sh!(until r#"! test -e "$out/hold""#, "the test to let the second run go on")
            ),
        );
        checkout.commits("base");
        checkout.writes("notes.txt", "stashed\n");
        checkout.git(&["stash", "push", "-q"]);
        checkout
    }

    fn with_a_fix_and_two_tests() -> Checkout {
        let checkout = Checkout::new();
        checkout.writes("notes.txt", "staged\n");
        checkout.git(&["add", "notes.txt"]);
        checkout.writes("notes.txt", "staged, then changed\n");
        checkout.writes("untracked.txt", "new\n");
        checkout.writes("src/lib.rs", &fixed_with(&format!("{TIED}{UNRELATED}")));
        checkout
    }

    fn with_a_failure_of_its_own_beside_an_earlier_one() -> Checkout {
        let checkout = Checkout::new();
        checkout.writes("results.txt", "test old ... FAILED\ntest young ... ok\n");
        checkout.writes(
            "fails_some.sh",
            &format!(
                "test -e prepared.txt && if test -e '{out}/hold'; then touch '{out}/second'; {wait}; fi\ncat results.txt\n! grep -q FAILED results.txt\n",
                out = checkout.dir.path().display(),
                wait = test_services::wait_in_sh!(until r#"! test -e "$out/hold""#, "the test to let the run go on")
                    .replace("$out", &checkout.dir.path().display().to_string()),
            ),
        );
        checkout.commits("a base with a failure");
        checkout.git(&["checkout", "-q", "-b", "work"]);
        checkout.writes(
            "results.txt",
            "test old ... FAILED\ntest young ... FAILED\n",
        );
        checkout.git(&["add", "results.txt"]);
        checkout.writes("notes.txt", "changed and not staged\n");
        checkout.writes("untracked.txt", "new\n");
        checkout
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
        String::from_utf8(output.stdout).unwrap()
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

    fn runs(&self) -> usize {
        std::fs::read_to_string(self.told("runs"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn state(&self) -> (BTreeMap<PathBuf, Vec<u8>>, Vec<u8>, String) {
        let mut files = BTreeMap::new();
        let mut directories = vec![self.root.clone()];
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.ends_with(".git") || path.ends_with(".wf") {
                    continue;
                }
                if path.is_dir() {
                    directories.push(path);
                } else {
                    files.insert(path.clone(), std::fs::read(&path).unwrap());
                }
            }
        }
        let index = std::fs::read(self.root.join(".git/index")).unwrap();
        let said = [
            &["stash", "list", "--format=%H %gd"][..],
            &["for-each-ref"],
            &["rev-parse", "--symbolic-full-name", "HEAD"],
            &["status", "--porcelain"],
        ]
        .map(|args| self.git(args))
        .join("--\n");
        (files, index, said)
    }

    fn copies(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.root.join(".wf/owner-copies"))
            .map(|found| found.map(|entry| entry.unwrap().path()).collect())
            .unwrap_or_default()
    }

    fn linked_trees(&self) -> Vec<PathBuf> {
        match std::fs::read_dir(self.root.join(".git/worktrees")) {
            Ok(found) => found.map(|entry| entry.unwrap().path()).collect(),
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("cannot read the linked work trees: {error}"),
        }
    }

    fn waits_until_no_tree_is_linked(&self) {
        let mut linked = Vec::new();
        for _ in 0..LOOKS {
            linked = self.linked_trees();
            if linked.is_empty() {
                return;
            }
            std::thread::sleep(BETWEEN_LOOKS);
        }
        panic!("the run did not remove its tree within 30s: {linked:?} is still linked");
    }

    fn factory(&self, args: &[&str]) -> std::process::Output {
        self.command(args, None).output().unwrap()
    }

    fn command(&self, args: &[&str], session: Option<&str>) -> Command {
        let mut command = command_in_world(FACTORY, self.dir.path());
        command
            .args(args)
            .current_dir(&self.root)
            .env("TOOL_FACTORY_PROVES_NEW_TESTS", "1");
        for unset in [
            "WF_STATE_DIR",
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "T3CODE_THREAD_ID",
            "CLAUDE_CODE_SESSION_ID",
        ] {
            command.env_remove(unset);
        }
        if let Some(session) = session {
            command.env("CLAUDE_CODE_SESSION_ID", session);
        }
        command
    }

    fn jobs(&self) -> Vec<Value> {
        if !self.root.join(".wf/state.db").exists() {
            return Vec::new();
        }
        let listed = self.factory(&["--json", "job", "list"]);
        assert!(listed.status.success(), "{listed:?}");
        serde_json::from_slice(&listed.stdout).unwrap()
    }

    fn mcp(&self, session: Option<&str>) -> Mcp {
        let mut child = self
            .command(&["mcp"], session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut mcp = Mcp {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
            taken_over: 0,
        };
        mcp.request("initialize", json!({}));
        mcp
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.told("hold"));
        for job in self.jobs() {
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
    taken_over: usize,
}

impl Mcp {
    fn request(&mut self, method: &str, params: Value) -> Value {
        let stdin = self.stdin.as_mut().unwrap();
        let asked = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(stdin, "{asked}").unwrap();
        stdin.flush().unwrap();
        self.hears()
    }

    fn hears(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line:?}"))
    }

    fn call(&mut self, arguments: Value) -> (bool, String) {
        self.call_of("new_tests", arguments)
    }

    fn call_of(&mut self, tool: &str, arguments: Value) -> (bool, String) {
        let mut reply = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        if reply["method"] == "notifications/tools/list_changed" {
            self.taken_over += 1;
            reply = self.hears();
        }
        let result = &reply["result"];
        let refused = result["isError"]
            .as_bool()
            .unwrap_or_else(|| panic!("{reply}"));
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (refused, text)
    }

    fn answer(&mut self, arguments: Value) -> String {
        let (refused, text) = self.call(arguments);
        assert!(!refused, "{text}");
        text
    }

    fn answer_of(&mut self, tool: &str, arguments: Value) -> String {
        let (refused, text) = self.call_of(tool, arguments);
        assert!(!refused, "{text}");
        text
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

fn fixed_with(tests: &str) -> String {
    format!("{FIXED}\n#[cfg(test)]\nmod tests {{\n{tests}}}\n")
}

fn asked() -> Value {
    json!({"check": "run_tests", "target": "tests.sh"})
}

fn at_once() -> Value {
    json!({"check": "run_tests", "target": "tests.sh", "wait_seconds": 0})
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..LOOKS {
        if done() {
            return;
        }
        std::thread::sleep(BETWEEN_LOOKS);
    }
    panic!("{what} did not happen within 30s");
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

#[test]
fn an_uncommitted_fix_tells_the_test_tied_to_it_from_one_that_asserts_nothing_about_it() {
    let checkout = Checkout::with_a_fix_and_two_tests();
    let before = checkout.state();
    let mut mcp = checkout.mcp(None);
    let said = mcp.answer(asked());
    assert!(said.starts_with(TIED_AND_UNRELATED_READ), "{said}");
    assert!(!said.contains("have changed since"), "{said}");
    assert_eq!(checkout.runs(), 2);
    assert_eq!(checkout.state(), before);
    assert_eq!(checkout.copies(), Vec::<PathBuf>::new());
    assert_eq!(checkout.linked_trees(), Vec::<PathBuf>::new());
}

#[test]
fn a_server_killed_during_the_second_run_leaves_the_checkout_alone_and_the_next_one_answers() {
    let checkout = Checkout::with_a_fix_and_two_tests();
    std::fs::write(checkout.told("hold"), "").unwrap();
    let before = checkout.state();
    let session = Some("0193b3c4-new-tests");
    let mut first = checkout.mcp(session);
    let said = first.answer(at_once());
    assert!(said.starts_with("still running `sh tests.sh`"), "{said}");
    wait_for("the second run", || exists(&checkout.told("second")));
    assert_eq!(checkout.state(), before);
    first.kill_server();
    assert_eq!(checkout.state(), before);
    let mut next = checkout.mcp(session);
    let said = next.answer(at_once());
    assert!(said.starts_with("still running `sh tests.sh`"), "{said}");
    checkout.writes("untracked.txt", "newer\n");
    std::fs::remove_file(checkout.told("hold")).unwrap();
    let said = next.answer(asked());
    assert!(said.starts_with(TIED_AND_UNRELATED_READ), "{said}");
    assert!(said.contains("have changed since"), "{said}");
    checkout.writes("untracked.txt", "new\n");
    assert_eq!(checkout.jobs().len(), 1);
    assert_eq!(checkout.state(), before);
    assert_eq!(checkout.copies(), Vec::<PathBuf>::new());
    assert_eq!(checkout.linked_trees(), Vec::<PathBuf>::new());
}

#[test]
fn a_newer_build_that_takes_the_session_over_during_the_second_run_answers_from_the_same_runs() {
    for session in [None, Some("0193b3c4-taken-over")] {
        let checkout = Checkout::with_a_fix_and_two_tests();
        std::fs::write(checkout.told("hold"), "").unwrap();
        let before = checkout.state();
        let mut mcp = checkout.mcp(session);
        mcp.answer(at_once());
        wait_for("the second run", || exists(&checkout.told("second")));
        let store = MovedStore::of(&checkout.root.join(".wf"));
        store.has_a_newer_build();
        store.moves();
        let said = mcp.answer(at_once());
        assert!(said.starts_with("still running `sh tests.sh`"), "{said}");
        assert_eq!(mcp.taken_over, 1, "{session:?}");
        std::fs::remove_file(checkout.told("hold")).unwrap();
        let said = mcp.answer(asked());
        assert!(said.starts_with(TIED_AND_UNRELATED_READ), "{said}");
        assert_eq!(checkout.runs(), 2, "{session:?}");
        assert_eq!(checkout.jobs().len(), 1, "{session:?}");
        assert_eq!(checkout.state(), before);
        assert_eq!(checkout.copies(), Vec::<PathBuf>::new());
        assert_eq!(checkout.linked_trees(), Vec::<PathBuf>::new());
    }
}

#[test]
fn a_copy_nobody_asks_about_again_is_removed_by_its_run_and_the_next_server() {
    let checkout = Checkout::with_a_fix_and_two_tests();
    std::fs::write(checkout.told("hold"), "").unwrap();
    let mut killed = checkout.mcp(None);
    killed.answer(at_once());
    wait_for("the second run", || exists(&checkout.told("second")));
    killed.kill_server();
    checkout.mcp(None).end_session();
    assert_eq!(
        checkout.linked_trees().len(),
        1,
        "a copy a run still works in is kept"
    );
    std::fs::remove_file(checkout.told("hold")).unwrap();
    checkout.waits_until_no_tree_is_linked();
    wait_for("the next server removing the rest", || {
        checkout.mcp(None).end_session();
        checkout.copies().is_empty()
    });
}

#[test]
fn a_session_that_ends_during_the_second_run_ends_it_and_its_copy() {
    let checkout = Checkout::with_a_fix_and_two_tests();
    std::fs::write(checkout.told("hold"), "").unwrap();
    let before = checkout.state();
    let mut mcp = checkout.mcp(None);
    mcp.answer(at_once());
    wait_for("the second run", || exists(&checkout.told("second")));
    mcp.end_session();
    checkout.waits_until_no_tree_is_linked();
    assert_eq!(checkout.state(), before);
}

#[test]
fn the_linked_trees_can_be_read_while_the_last_one_is_removed() {
    let checkout = Checkout::new();
    let trees = checkout.root.join(".git/worktrees");
    let copy = trees.join("copy");
    std::thread::scope(|scope| {
        let removing = scope.spawn(|| {
            for _ in 0..5000 {
                std::fs::create_dir_all(&copy).unwrap();
                std::fs::write(copy.join("gitdir"), "/removed/copy/.git\n").unwrap();
                std::fs::write(copy.join("commondir"), "../..\n").unwrap();
                std::fs::remove_dir_all(&trees).unwrap();
            }
        });
        while !removing.is_finished() {
            checkout.linked_trees();
        }
    });
    assert_eq!(checkout.linked_trees(), Vec::<PathBuf>::new());
}

#[test]
fn a_restart_gives_up_the_runs_under_way_and_reads_the_files_as_they_are_now() {
    let checkout = Checkout::with_a_fix_and_two_tests();
    std::fs::write(checkout.told("hold"), "").unwrap();
    let mut mcp = checkout.mcp(None);
    mcp.answer(at_once());
    wait_for("the second run", || exists(&checkout.told("second")));
    checkout.writes("src/lib.rs", &fixed_with(UNRELATED));
    std::fs::remove_file(checkout.told("hold")).unwrap();
    let mut again = asked();
    again["restart"] = json!(true);
    let said = mcp.answer(again);
    assert!(
        said.starts_with("src/lib.rs: tests::unrelated: passes either way\n\n"),
        "{said}"
    );
    assert_eq!(checkout.jobs().len(), 2);
    checkout.waits_until_no_tree_is_linked();
}

#[test]
fn a_session_holding_a_unit_is_told_its_checkout_is_not_where_the_unit_is_worked() {
    let checkout = Checkout::with_a_fix_and_two_tests();
    let session = "0193b3c4-holds-a-unit";
    let mut mcp = checkout.mcp(Some(session));
    let holder = format!("claude-session-{session}");
    for args in [
        &["tracker", "add", "Write"][..],
        &["tracker", "claim", "--holder", &holder],
    ] {
        let ran = checkout.factory(args);
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }
    let (refused, said) = mcp.call(asked());
    assert!(
        refused && said.contains("call it when the session holds no unit"),
        "{said}"
    );
    assert_eq!(checkout.runs(), 0);
}

#[test]
fn with_no_new_test_it_says_so_and_runs_nothing() {
    let checkout = Checkout::new();
    checkout.writes("src/lib.rs", FIXED);
    let mut mcp = checkout.mcp(None);
    let said = mcp.answer(asked());
    assert!(
        said.starts_with("The files as they stand add no test to HEAD, so nothing was run."),
        "{said}"
    );
    assert_eq!(checkout.runs(), 0);
    assert_eq!(checkout.jobs(), Vec::<Value>::new());
    assert_eq!(checkout.copies(), Vec::<PathBuf>::new());
}

#[test]
fn a_go_file_is_named_as_not_read_and_a_typescript_test_is_read_from_its_report() {
    let checkout = Checkout::new();
    checkout.writes(
        "jest.sh",
        r#"grep -q '{ 2 }' src/lib.rs && how=passed || how=failed
printf '{"testResults":[{"name":"%s/e2e.ts","assertionResults":[{"ancestorTitles":["cart"],"title":"adds","status":"%s"}]}]}\n' "$(pwd -P)" $how
"#,
    );
    checkout.commits("a base with a stand-in for jest");
    checkout.writes("cart_test.go", "package cart\n");
    let mut mcp = checkout.mcp(None);
    let said = mcp.answer(asked());
    assert!(
        said.starts_with("Could not tell whether the files as they stand add a test to HEAD")
            && said.ends_with("\n- cart_test.go"),
        "{said}"
    );
    assert_eq!(checkout.jobs(), Vec::<Value>::new());

    std::fs::remove_file(checkout.root.join("cart_test.go")).unwrap();
    checkout.writes("src/lib.rs", FIXED);
    checkout.writes(
        "e2e.ts",
        "describe('cart', () => { it('adds', () => { go(); }); });\n",
    );
    let said = mcp.answer(json!({"check": "run_tests", "target": "jest.sh"}));
    assert!(
        said.starts_with("e2e.ts: cart > adds: fails without the change\n"),
        "{said}"
    );
}

#[test]
fn work_that_is_committed_already_is_read_from_the_commit_before_it() {
    let checkout = Checkout::with_a_fix_and_two_tests();
    checkout.commits("fix");
    let mut mcp = checkout.mcp(None);
    let mut asked = asked();
    asked["base"] = json!("HEAD~1");
    let said = mcp.answer(asked);
    assert!(said.starts_with(TIED_AND_UNRELATED_READ), "{said}");
}

#[test]
fn a_command_that_cannot_start_in_the_copy_could_not_tell() {
    let checkout = Checkout::with_a_fix_and_two_tests();
    let mut mcp = checkout.mcp(None);
    let said = mcp.answer(json!({"check": "starts_nothing"}));
    assert!(
        said.starts_with(
            "could not tell which new tests fail without the change: cannot start no-such-program"
        ),
        "{said}"
    );
    assert_eq!(checkout.copies(), Vec::<PathBuf>::new());
    assert_eq!(checkout.linked_trees(), Vec::<PathBuf>::new());
}

#[test]
fn a_check_or_target_or_base_that_is_none_here_is_refused_before_anything_runs() {
    let checkout = Checkout::with_a_fix_and_two_tests();
    let mut mcp = checkout.mcp(None);
    for (arguments, why) in [
        (json!({"check": "nope"}), "\"nope\" is no check here"),
        (
            json!({"check": "run_tests"}),
            "the check run_tests needs a target",
        ),
        (
            json!({"check": "has_notes", "target": "tests.sh"}),
            "the check has_notes takes no target: call new_tests",
        ),
        (
            json!({"check": "has_notes", "base": "nope"}),
            "\"nope\" names no commit here",
        ),
    ] {
        let (refused, said) = mcp.call(arguments);
        assert!(refused && said.contains(why), "{said}");
    }
    assert_eq!(checkout.jobs(), Vec::<Value>::new());
}

#[test]
fn the_command_that_removes_its_tree_refuses_to_run_in_the_checkout() {
    let checkout = Checkout::with_a_fix_and_two_tests();
    let before = checkout.state();
    let refused = checkout.factory(&["new-tests-in-a-copy", "--base", "HEAD", "--", "true"]);
    assert!(!refused.status.success());
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(
        said.contains("is no copy the new_tests tool made"),
        "{said}"
    );
    assert_eq!(checkout.state(), before);
}

const FAILS_SOME_TOLD: &str = "New, failing only with the change: 1\n- young\nEarlier, failing before the change too: 1\n- old\n";

#[test]
fn a_run_before_the_change_leaves_the_checkout_alone_also_when_killed_and_tells_old_from_new() {
    let checkout = Checkout::with_a_failure_of_its_own_beside_an_earlier_one();
    let before = checkout.state();
    let session = Some("0193b3c4-failed-before");
    let fails_some = json!({"check": "fails_some"});
    let at_once = json!({"check": "fails_some", "wait_seconds": 0});
    let still_running = "Still running fails_some at commit ";

    let mut first = checkout.mcp(session);
    let said = first.answer_of("run_check", fails_some.clone());
    assert!(
        said.contains("the check fails_some failed: exit 1.")
            && said.contains("call the tool failed_before with check fails_some"),
        "{said}"
    );
    std::fs::write(checkout.told("hold"), "").unwrap();
    let said = first.answer_of("failed_before", at_once.clone());
    assert!(said.starts_with(still_running), "{said}");
    wait_for("the run before the change", || {
        exists(&checkout.told("second"))
    });
    assert_eq!(checkout.state(), before);
    first.kill_server();
    assert_eq!(checkout.state(), before);

    let mut next = checkout.mcp(session);
    let said = next.answer_of("failed_before", at_once);
    assert!(said.starts_with(still_running), "{said}");
    let job = checkout.jobs().last().unwrap()["id"].to_string();
    checkout.factory(&["job", "stop", &job]);
    let said = next.answer_of("failed_before", fails_some.clone());
    assert!(
        said.starts_with("Could not tell which failures of fails_some were there before"),
        "{said}"
    );
    assert_eq!(checkout.state(), before);
    assert_eq!(checkout.copies(), Vec::<PathBuf>::new());
    assert_eq!(checkout.linked_trees(), Vec::<PathBuf>::new());

    std::fs::remove_file(checkout.told("hold")).unwrap();
    let told = next.answer_of("failed_before", fails_some);
    assert!(told.contains(FAILS_SOME_TOLD), "{told}");
    assert!(told.contains("the check is still failed"), "{told}");
    assert_eq!(checkout.state(), before);
    assert_eq!(checkout.copies(), Vec::<PathBuf>::new());
    assert_eq!(checkout.linked_trees(), Vec::<PathBuf>::new());
}
