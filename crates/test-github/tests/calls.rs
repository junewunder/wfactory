#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new() -> Fake {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake { dir };
        std::fs::create_dir(fake.state()).unwrap();
        let made = Command::new("git")
            .args(["init", "-q", "--bare", "-b", "main"])
            .arg(fake.origin())
            .status();
        assert!(made.unwrap().success());
        test_github::install(&fake.program(), &fake.state(), &fake.origin()).unwrap();
        fake
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("a \"state\" folder")
    }

    fn origin(&self) -> PathBuf {
        self.dir.path().join("origin.git")
    }

    fn program(&self) -> PathBuf {
        self.dir.path().join("fake-gh")
    }

    fn answers(&self, call: &[&str]) -> Output {
        answer_of(&self.program(), call)
    }

    fn hook_before(&self, command: &str, script: &str) {
        let hook = self.state().join(format!("before-{command}"));
        os::write_program(hook, format!("#!/bin/sh\n{script}\n")).unwrap();
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.state().join("calls")).unwrap_or_default()
    }
}

fn answer_of(program: &Path, call: &[&str]) -> Output {
    Command::new(program).args(call).output().unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn a_call_it_does_not_know_fails_and_names_the_call() {
    let fake = Fake::new();
    for (call, named) in [
        (&["repo", "delete", "o/r"][..], "repo delete"),
        (&["pr", "reopen", "1"], "pr reopen"),
        (&["api", "user/keys"], "api user/keys"),
        (
            &[
                "api",
                "--silent",
                "-X",
                "PUT",
                "repos/{owner}/{repo}/topics",
            ],
            "api repos/{owner}/{repo}/topics",
        ),
        (&["pr"], "pr "),
    ] {
        let answer = fake.answers(call);
        assert_eq!(answer.status.code(), Some(2), "{call:?}: {answer:?}");
        assert_eq!(
            text(&answer.stderr),
            format!("the fake gh does not know {named}\n")
        );
        assert!(answer.stdout.is_empty(), "{answer:?}");
    }
}

#[test]
fn a_hook_runs_once_before_its_call_and_what_it_prints_is_no_part_of_the_answer() {
    let fake = Fake::new();
    fake.hook_before(
        "auth-token",
        r#"echo "$FAKE_GH_ORIGIN"
cat "$FAKE_GH_STATE/calls" 2>/dev/null
true"#,
    );
    let first = fake.answers(&["auth", "token"]);
    assert_eq!(text(&first.stdout), "fake-token\n");
    assert_eq!(
        text(&first.stderr),
        format!("{}\n", fake.origin().display()),
        "the hook runs before the call is written down"
    );
    let second = fake.answers(&["auth", "token"]);
    assert_eq!(text(&second.stdout), "fake-token\n");
    assert!(second.stderr.is_empty(), "{second:?}");
    assert_eq!(fake.calls(), "auth token\nauth token\n");
}

#[test]
fn a_hook_that_fails_ends_the_call_with_its_status_and_words() {
    let fake = Fake::new();
    fake.hook_before("auth-token", "echo 'rate limit' >&2\nexit 4");
    let refused = fake.answers(&["auth", "token"]);
    assert_eq!(refused.status.code(), Some(4));
    assert_eq!(text(&refused.stderr), "rate limit\n");
    assert!(refused.stdout.is_empty(), "{refused:?}");
    assert_eq!(fake.calls(), "");
    assert!(fake.answers(&["auth", "token"]).status.success());
}

#[test]
fn calls_at_the_same_moment_take_turns() {
    let fake = Fake::new();
    let comment = |_| {
        let call = [
            "api",
            "repos/{owner}/{repo}/issues/1/comments",
            "-f",
            "body=hello",
        ];
        text(&fake.answers(&call).stdout).to_owned()
    };
    let mut answers: Vec<String> = std::thread::scope(|scope| {
        let asked: Vec<_> = (0..8).map(|n| scope.spawn(move || comment(n))).collect();
        asked.into_iter().map(|one| one.join().unwrap()).collect()
    });
    answers.sort();
    let each_its_own: Vec<String> = (7000..7008)
        .map(|comment| format!("https://github.test/o/r/pull/1#issuecomment-{comment}\n"))
        .collect();
    assert_eq!(answers, each_its_own);
}

#[test]
fn a_pull_request_names_its_base_and_author_and_a_login_its_permission() {
    let fake = Fake::new();
    let pull_request = fake.state().join("pr/1");
    std::fs::create_dir_all(&pull_request).unwrap();
    std::fs::write(pull_request.join("state"), "OPEN\n").unwrap();
    std::fs::write(pull_request.join("merge_commit"), "").unwrap();
    std::fs::write(pull_request.join("branch"), "work\n").unwrap();
    std::fs::write(pull_request.join("mergeable"), "MERGEABLE\n").unwrap();
    let ends_with = |end: &str| {
        let answer = fake.answers(&["pr", "view", "1"]);
        assert!(text(&answer.stdout).ends_with(end), "{answer:?}");
    };
    ends_with("\"baseRefName\":\"main\",\"author\":{\"login\":\"keeper\"}}\n");
    std::fs::write(pull_request.join("base"), "next\n").unwrap();
    std::fs::write(pull_request.join("author"), "guest\n").unwrap();
    ends_with("\"baseRefName\":\"next\",\"author\":{\"login\":\"guest\"}}\n");

    let permission = |login: &str| {
        let path = format!("repos/{{owner}}/{{repo}}/collaborators/{login}/permission");
        fake.answers(&["api", &path])
    };
    assert_eq!(text(&permission("guest").stdout), "write\n");
    std::fs::write(fake.state().join("permission-guest"), "read\n").unwrap();
    assert_eq!(text(&permission("guest").stdout), "read\n");
    std::fs::write(fake.state().join("unknown-guest"), "").unwrap();
    let refused = permission("guest");
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(text(&refused.stderr), "gh: Not Found (HTTP 404)\n");
}

#[test]
fn the_issue_api_keeps_any_text_as_it_was_and_refuses_a_call_it_does_not_know() {
    let fake = Fake::new();
    let program = fake.dir.path().join("issue-api");
    test_github::install_issue_api(&program, &fake.state()).unwrap();
    let escaped = r#"[{"number":7,"body":"a \"b\" \\ \/ \r\n\t\u0001 \u00e9\ud83d\ude00","sum":-1.5e3,"none":null,"in":[[],{}]}]"#;
    std::fs::write(fake.state().join("issues"), escaped).unwrap();
    let read = answer_of(&program, &["api", "repos/o/r/issues/7"]);
    assert_eq!(
        text(&read.stdout),
        "{\"number\": 7, \"body\": \"a \\\"b\\\" \\\\ / \\r\\n\\t\\u0001 é😀\", \"sum\": -1.5e3, \"none\": null, \"in\": [[], {}]}\n",
        "{read:?}"
    );
    for (call, named) in [
        (&["pr", "list"][..], "pr list"),
        (&["api", "--paginate", "repos/o/r/pulls"], "api pulls"),
        (&["api", "-X", "POST", "repos/o/r/pulls"], "api pulls"),
    ] {
        let refused = answer_of(&program, call);
        assert_eq!(refused.status.code(), Some(2), "{call:?}: {refused:?}");
        assert_eq!(
            text(&refused.stderr),
            format!("the fake gh does not know {named}\n")
        );
    }
}

#[test]
fn an_issue_the_state_folder_holds_is_listed_by_its_label_until_it_is_closed() {
    let fake = Fake::new();
    let held = fake.state().join("issue");
    std::fs::create_dir(&held).unwrap();
    for (number, label) in [("101", "ready"), ("102", "someday")] {
        let issue = format!(
            r#"{{"number":{number},"title":"Greet","body":"","state":"OPEN","labels":[{{"name":"{label}"}}]}}"#
        );
        std::fs::write(held.join(number), issue).unwrap();
    }
    let listed = || {
        let search = ["issue", "list", "--repo", "o/r", "--search", "label:ready"];
        text(&fake.answers(&search).stdout).to_owned()
    };
    let shows = |state: &str| {
        let answer = fake.answers(&["issue", "view", "101", "--repo", "o/r"]);
        assert!(text(&answer.stdout).contains(state), "{answer:?}");
    };
    assert!(listed().contains("\"number\": 101"), "{}", listed());
    assert!(!listed().contains("102"), "{}", listed());
    shows("\"stateReason\": null");

    let close = [
        "issue",
        "close",
        "101",
        "--repo",
        "o/r",
        "--comment",
        "done",
    ];
    let closed = fake.answers(&close);
    assert!(closed.status.success(), "{closed:?}");
    assert_eq!(listed(), "[]\n");
    shows("\"stateReason\": \"COMPLETED\"");
    let said = std::fs::read_to_string(fake.state().join("issue_comments-101")).unwrap();
    assert_eq!(said, "\"done\"\n");
    let unknown = fake.answers(&["issue", "close", "7"]);
    assert_eq!(unknown.status.code(), Some(1), "{unknown:?}");
}
