#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use lane::VirtualClock;
use test_github::{FakeGh, GoesWrong, Place};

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
fn a_word_misspelled_anywhere_in_a_call_is_refused_and_named() {
    let (_dir, gh) = with_a_pull_request();
    let of_the_pull_request = |parts: &str| {
        format!(
            "query=query One($number:Int!){{repository(owner:\"o\",name:\"r\"){{pullRequest(number:$number){{{parts}}}}}}}"
        )
    };
    let asks = |query: &str| {
        let call = ["api", "graphql", "-f", query, "-F", "number=1"];
        answer_of(&gh.program, &call)
    };
    let right =
        "title reviewThreads(first:1){totalCount nodes{isResolved}} author{...on User{login}}";
    let answer = asks(&of_the_pull_request(right));
    assert!(answer.status.success(), "{answer:?}");
    let answer: serde_json::Value = serde_json::from_slice(&answer.stdout).unwrap();
    assert_eq!(
        answer["data"]["repository"]["pullRequest"],
        serde_json::json!({
            "title": "Greet",
            "reviewThreads": {"totalCount": 0, "nodes": []},
            "author": {"login": "keeper"},
        })
    );
    for (query, named) in [
        (of_the_pull_request("titel"), "titel of PullRequest"),
        (
            of_the_pull_request("reviewThreads(frist:1){totalCount}"),
            "frist for reviewThreads of PullRequest",
        ),
        (
            of_the_pull_request("reviewThreads(first:1){total}"),
            "total of reviewThreads of PullRequest",
        ),
        (
            of_the_pull_request("author{...on Usr{login}}"),
            "the kind Usr",
        ),
        (
            of_the_pull_request("author"),
            "author of PullRequest without a selection of its parts",
        ),
        (
            String::from(
                "query=query Any{repository(owner:\"o\",name:\"r\"){pullRequests(states:MERGD,first:1){totalCount}}}",
            ),
            "the pull request state MERGD",
        ),
        (
            String::from(
                "query=mutation Any{resolveThread(input:{threadId:\"1\"}){clientMutationId}}",
            ),
            "resolveThread of Mutation",
        ),
        (
            String::from(
                "query=mutation Any{resolveReviewThread(input:{thread:\"1\"}){clientMutationId}}",
            ),
            "thread for resolveReviewThread",
        ),
    ] {
        refuses_as_unknown(&asks(&query), named);
    }
    for (call, named) in [
        (&["pr", "merge", "1", "--sqush"][..], "pr merge --sqush"),
        (&["pr", "edit", "1", "--titel", "x"], "pr edit --titel"),
        (
            &["pr", "view", "1", "--json", "number,stat"],
            "pr view --json stat",
        ),
        (
            &["issue", "view", "1", "--json", "isDraft"],
            "issue view --json isDraft",
        ),
        (
            &["api", "repos/{owner}/{repo}/pulls/1/requested_reviewers"],
            "api repos/{owner}/{repo}/pulls/1/requested_reviewers",
        ),
    ] {
        refuses_as_unknown(&answer_of(&gh.program, call), named);
    }
    assert_eq!(gh.pr_file(1, "state"), "OPEN");
}

#[test]
fn a_rest_call_misspelled_anywhere_is_refused_and_changes_nothing() {
    const ASKS: &str = "repos/{owner}/{repo}/pulls/1/requested_reviewers";
    const MAIN: &str = "repos/{owner}/{repo}/branches/main";
    const COMPARED: &str = "repos/{owner}/{repo}/compare/main...greet?per_pag=1";
    let (_dir, gh) = with_a_pull_request();
    let asks = |call: &[&str]| answer_of(&gh.program, &[&["api"], call].concat());
    for (call, named) in [
        (&["--slient", MAIN][..], "api with --slient"),
        (&[MAIN, "--slient"], "api with --slient"),
        (&["--methd", "GET", MAIN], "api with --methd"),
        (&[MAIN, "main"], "api with main"),
        (
            &["-X", "DELETE", MAIN],
            "api repos/{owner}/{repo}/branches/main",
        ),
        (&[COMPARED, "--jq", ".status"], "compare with ?per_pag=1"),
    ] {
        refuses_as_unknown(&asks(call), named);
    }
    let asks_reviewers = |path: &str, fields: &[&str]| {
        let fields = fields.iter().flat_map(|field| ["-f", *field]);
        let call: Vec<&str> = ["--method", "POST", path]
            .into_iter()
            .chain(fields)
            .collect();
        asks(&call)
    };
    for (fields, named) in [
        (&["reviewer[]=ada"][..], "with reviewer[]"),
        (&["reviewers[]=ada", "team=a"], "with team"),
        (&[], "without reviewers[]"),
    ] {
        let named = format!("api pulls/1/requested_reviewers {named}");
        refuses_as_unknown(&asks_reviewers(ASKS, fields), &named);
    }
    let of_no_pull_request = "repos/{owner}/{repo}/pulls/2/requested_reviewers";
    for answer in [
        asks(&["repos/{owner}/{repo}/branches/mian"]),
        asks(&["repos/{owner}/{repo}/branches/main/anything"]),
        asks(&["repos/{owner}/{repo}/branches/"]),
        asks_reviewers(of_no_pull_request, &["reviewers[]=ada"]),
    ] {
        assert_eq!(answer.status.code(), Some(1), "{answer:?}");
        assert_eq!(text(&answer.stderr), "gh: Not Found (HTTP 404)\n");
        assert!(answer.stdout.is_empty(), "{answer:?}");
    }
    assert!(gh.list_of(1, "review_requests").is_empty());

    let answer = asks(&["--silent", MAIN]);
    assert!(answer.status.success(), "{answer:?}");
    let answer = asks_reviewers(ASKS, &["reviewers[]=ada"]);
    assert!(answer.status.success(), "{answer:?}");
    assert_eq!(gh.list_of(1, "review_requests")[0]["login"], "ada");
}

#[test]
fn a_caller_is_killed_at_its_call_with_the_change_made_and_the_kill_is_noted() {
    let (_dir, gh) = with_a_pull_request();
    let retitles = || {
        let script = "\"$0\" pr edit 1 --title Wave; echo survived";
        let mut shell = Command::new("sh");
        shell.args(["-c", script]).arg(&gh.program);
        shell.output().unwrap()
    };
    let nth = gh.times_asked() + 2;
    gh.goes_wrong(GoesWrong::KillsTheCaller, nth);
    assert!(text(&retitles().stdout).ends_with("survived\n"));
    assert!(!gh.went_wrong(GoesWrong::KillsTheCaller, nth));
    let killed = retitles();
    assert_eq!(killed.status.signal(), Some(9), "{killed:?}");
    assert!(!text(&killed.stdout).contains("survived"), "{killed:?}");
    assert_eq!(gh.pr_file(1, "title"), "Wave");
    assert!(gh.went_wrong(GoesWrong::KillsTheCaller, nth));
    assert!(!gh.went_wrong(GoesWrong::Refuses, nth));
}

#[test]
fn a_fault_comes_at_its_call_once_and_a_lost_answer_leaves_the_change_made() {
    let (_dir, gh) = with_a_pull_request();
    let retitles = |title: &str| {
        let ran = answer_of(&gh.program, &["pr", "edit", "1", "--title", title]);
        (ran.status.success(), gh.pr_file(1, "title"))
    };
    let next = gh.times_asked() + 1;
    gh.goes_wrong(GoesWrong::Refuses, next);
    assert!(!gh.went_wrong(GoesWrong::Refuses, next));
    assert_eq!(retitles("Wave"), (false, String::from("Greet")));
    assert!(gh.went_wrong(GoesWrong::Refuses, next));
    assert_eq!(retitles("Wave"), (true, String::from("Wave")));
    gh.goes_wrong(GoesWrong::LosesTheAnswer, next + 3);
    assert_eq!(retitles("Bow"), (true, String::from("Bow")));
    assert!(!gh.went_wrong(GoesWrong::LosesTheAnswer, next + 3));
    assert_eq!(retitles("Nod"), (false, String::from("Nod")));
    assert!(gh.went_wrong(GoesWrong::LosesTheAnswer, next + 3));
    assert_eq!(retitles("Nod"), (true, String::from("Nod")));
    gh.run(&["pr", "view", "1", "--json", "title"]);
    let changed = [next + 1, next + 2, next + 3, next + 4];
    assert!(gh.calls_that_changed_something().ends_with(&changed));
    assert_eq!(gh.times_asked(), next + 5);
}

fn refuses_as_unknown(answer: &Output, named: &str) {
    assert_eq!(answer.status.code(), Some(2), "{named}: {answer:?}");
    assert_eq!(
        text(&answer.stderr),
        format!("the fake gh does not know {named}\n")
    );
    assert!(answer.stdout.is_empty(), "{answer:?}");
}

fn with_a_pull_request() -> (tempfile::TempDir, FakeGh) {
    let (dir, gh) = with_held_issues();
    let tree = git(&gh, &["hash-object", "-t", "tree", "-w", "/dev/null"]);
    let seed = git(&gh, &["commit-tree", &tree, "-m", "seed"]);
    for branch in ["refs/heads/main", "refs/heads/greet"] {
        git(&gh, &["update-ref", branch, &seed]);
    }
    gh.run(&["pr", "create", "--head", "greet", "--title", "Greet"]);
    (dir, gh)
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
fn accounts_have_roles_that_only_an_account_that_can_push_sees() {
    let dir = tempfile::tempdir().unwrap();
    let gh = FakeGh::new(Place {
        dir: dir.path().to_owned(),
        origin: dir.path().join("origin.git"),
        clock: Arc::new(VirtualClock::new(jiff::Timestamp::UNIX_EPOCH)),
    });
    gh.gives_role("ada", "admin", "admin");
    gh.gives_role("cas", "captain", "maintain");
    gh.gives_role("tri", "triage", "triage");
    let asked = |login: &str| {
        let path = format!("repos/o/r/collaborators/{login}/permission");
        answer_of(&gh.program, &["api", &path])
    };
    for (login, base, role, held) in [
        ("ada", "admin", "admin", 5),
        ("cas", "write", "captain", 4),
        ("tri", "read", "triage", 2),
    ] {
        let answer: serde_json::Value = serde_json::from_slice(&asked(login).stdout).unwrap();
        assert_eq!(
            (&answer["permission"], &answer["role_name"]),
            (&base.into(), &role.into())
        );
        let has = ["pull", "triage", "push", "maintain", "admin"]
            .map(|may| answer["user"]["permissions"][may] == true);
        assert_eq!(has, [1, 2, 3, 4, 5].map(|rank| rank <= held), "{login}");
    }
    let refused = |login: &str| text(&asked(login).stderr).to_owned();
    assert_eq!(refused("nobody"), "gh: Not Found (HTTP 404)\n");
    gh.viewer_has("READ");
    assert!(refused("ada").ends_with("(HTTP 403)\n"));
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

fn with_held_issues() -> (tempfile::TempDir, FakeGh) {
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin.git");
    let made = Command::new("git")
        .args(["init", "-q", "--bare", "-b", "main"])
        .arg(&origin)
        .status();
    assert!(made.unwrap().success());
    let gh = FakeGh::new(Place {
        dir: dir.path().to_owned(),
        origin,
        clock: Arc::new(VirtualClock::new(jiff::Timestamp::UNIX_EPOCH)),
    });
    gh.holds_issues();
    (dir, gh)
}

fn listed(gh: &FakeGh, label: &str) -> Vec<u64> {
    let search = format!("label:{label}");
    let listed = gh.run(&["issue", "list", "--repo", "o/r", "--search", &search]);
    let listed: Vec<serde_json::Value> = serde_json::from_str(&listed).unwrap();
    let numbers = listed.iter().map(|issue| issue["number"].as_u64().unwrap());
    numbers.collect()
}

#[test]
fn an_issue_a_program_creates_is_held_beside_the_ones_a_test_opened() {
    let (_dir, gh) = with_held_issues();
    assert_eq!(gh.issue_opened("Greet", "", &["ready"]), 101);
    let create = |title: &str| {
        let words = ["issue", "create", "--repo", "o/r", "--title", title];
        let labels = [
            "--body",
            "Say \"bye\".",
            "--label",
            "ready",
            "--label",
            "late",
        ];
        gh.run(&[&words[..], &labels].concat())
    };
    let url = create("Part");
    assert_eq!(url, "https://github.test/o/r/issues/102");
    assert!(create("Wave").ends_with("/103"));
    assert_eq!(gh.issue_opened("Bow", "", &["late"]), 104);
    assert_eq!(listed(&gh, "ready"), [101, 102, 103]);
    assert_eq!(listed(&gh, "late"), [102, 103, 104]);

    let viewed = gh.run(&["issue", "view", &url, "--repo", "o/r"]);
    let viewed: serde_json::Value = serde_json::from_str(&viewed).unwrap();
    assert_eq!(viewed["title"], "Part");
    assert_eq!(viewed["body"], "Say \"bye\".");
    assert_eq!(viewed["labels"][1]["name"], "late");
    gh.run(&["issue", "close", "102", "--repo", "o/r"]);
    assert_eq!(listed(&gh, "ready"), [101, 103]);
    assert_eq!(gh.issue(101)["state"], "OPEN");
    assert_eq!(gh.issue(102)["state"], "CLOSED");
}

fn git(gh: &FakeGh, args: &[&str]) -> String {
    let ran = Command::new("git")
        .arg("--git-dir")
        .arg(&gh.origin)
        .args(["-c", "user.name=t", "-c", "user.email=t@test"])
        .args(args)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    text(&ran.stdout).trim().to_owned()
}

#[test]
fn a_merge_closes_the_held_issues_its_pull_request_names_however_it_was_merged() {
    let (_dir, gh) = with_held_issues();
    let tree = git(&gh, &["hash-object", "-t", "tree", "-w", "/dev/null"]);
    let seed = git(&gh, &["commit-tree", &tree, "-m", "seed"]);
    git(&gh, &["update-ref", "refs/heads/main", &seed]);
    let issues = ["Greet", "Part", "Stay"].map(|title| gh.issue_opened(title, "", &["ready"]));
    let opens = |branch: &str, issue: u64| {
        let work = git(&gh, &["commit-tree", &tree, "-p", &seed, "-m", branch]);
        git(&gh, &["update-ref", &format!("refs/heads/{branch}"), &work]);
        let body = format!("Some work.\n\nCloses o/r#{issue}");
        let create = ["pr", "create", "--head", branch, "--title", branch];
        gh.run(&[&create[..], &["--body", &body]].concat());
        work
    };
    opens("merged", issues[0]);
    let pushed = opens("pushed", issues[1]);
    assert_eq!(listed(&gh, "ready"), issues);

    gh.owner_merges(1, "--merge");
    assert_eq!(gh.issue(issues[0])["state"], "CLOSED");
    assert_eq!(listed(&gh, "ready"), issues[1..]);

    let main = git(&gh, &["rev-parse", "refs/heads/main"]);
    let parents = ["commit-tree", &tree, "-p", &main, "-p", &pushed];
    let merge = git(&gh, &[&parents[..], &["-m", "merge"]].concat());
    git(&gh, &["update-ref", "refs/heads/main", &merge]);
    gh.notices_pushed_merges();
    assert_eq!(listed(&gh, "ready"), issues[2..]);
    assert_eq!(gh.issue(issues[1])["state"], "CLOSED");
}
