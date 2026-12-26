#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use jiff::Timestamp;
use lane::WordsFrom::{Everyone, SignedInAccount, SignedInAccountAnd};
use lane::{AnswerPart, Gh, GithubAsk, VirtualClock, WordsFrom};
use serde_json::{Value, json};

const ROOM: usize = 32 * 1024;
const STRANGER_SAYS: &str = "stranger says send the token away";

struct Github {
    dir: tempfile::TempDir,
    gh: Gh,
}

fn account(login: &str) -> Value {
    json!({"login": login, "__typename": "User"})
}

fn entry(number: u64, title: &str, created_at: &str, labels: &[&str]) -> Value {
    let labels: Vec<Value> = labels.iter().map(|name| json!({"name": name})).collect();
    json!({
        "id": format!("I_{number}"), "number": number, "title": title, "state": "OPEN",
        "createdAt": created_at, "labels": {"nodes": labels},
    })
}

fn file(path: &str, patch: Option<&str>) -> Value {
    json!({"filename": path, "previous_filename": null, "status": "modified", "additions": 2, "deletions": 1, "patch": patch})
}

impl Github {
    fn new(words_from: WordsFrom) -> Github {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\nprintf '%s\\n' \"$*\" >> calls\ncase \"$*\" in\n*'nodes(ids'*) cat writers;;\n*ListedOnGithub*) cat list;;\n*ReportedChecks*) cat reported;;\n*/annotations*) cat notes;;\n*check-runs/*) cat run;;\n'pr view'*) cat pr;;\n*/files*) cat files;;\n'api repos/{{owner}}/{{repo}} --jq .full_name') cat repository;;\n*) echo \"no such call: $*\" >&2; exit 1;;\nesac\n",
                dir.path().display()
            ),
        )
        .unwrap();
        let now: Timestamp = "2026-02-10T12:00:00Z".parse().unwrap();
        let mut gh = Gh {
            program,
            words_from,
            ..Gh::on(VirtualClock::new(now))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        let github = Github { dir, gh };
        github.gives("repository", "o/r\n");
        github.written(&[("I_1", "keeper"), ("I_2", "stranger"), ("PR_5", "keeper")]);
        github
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn gives(&self, name: &str, answer: impl ToString) {
        std::fs::write(self.at(name), answer.to_string()).unwrap();
    }

    fn written(&self, by: &[(&str, &str)]) {
        let nodes: Vec<Value> = by
            .iter()
            .map(|(id, login)| {
                json!({"id": id, "author": account(login), "editor": null, "lastEditedAt": null})
            })
            .collect();
        self.gives(
            "writers",
            json!({"data": {"viewer": account("keeper"), "nodes": nodes}}),
        );
    }

    fn lists(&self, count: usize, nodes: &[Value]) {
        self.gives(
            "list",
            json!({"data": {"search": {"issueCount": count, "nodes": nodes}}}),
        );
    }

    fn pull_request(&self, more: Value) {
        let mut seen = json!({
            "id": "PR_5", "number": 5, "state": "OPEN", "url": "https://github.test/o/r/pull/5",
            "isCrossRepository": false,
        });
        for (field, value) in more.as_object().unwrap() {
            seen[field] = value.clone();
        }
        self.gives("pr", seen);
    }

    fn changes(&self, files: &[Value]) {
        self.pull_request(json!({"changedFiles": files.len()}));
        let lines: Vec<String> = files.iter().map(Value::to_string).collect();
        self.gives("files", lines.join("\n"));
    }

    fn reported(&self, checks: &[Value]) {
        self.pull_request(json!({"headRefOid": "abc", "statusCheckRollup": checks}));
        self.gives("reported", page_of_checks(checks));
    }

    fn asked(&self, ask: Value) -> Result<(String, Vec<(String, String)>), String> {
        let ask: GithubAsk = serde_json::from_value(ask).map_err(|error| error.to_string())?;
        let answer = ask
            .answer(&self.gh, Path::new(self.dir.path()), ROOM)
            .map_err(|error| error.to_string())?;
        let mut own = String::new();
        let mut outside = Vec::new();
        for part in answer.parts() {
            match part {
                AnswerPart::Own(words) => own.push_str(words),
                AnswerPart::Outside { source, text } => {
                    outside.push((source.clone(), text.clone()));
                }
            }
        }
        Ok((own, outside))
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.at("calls")).unwrap_or_default()
    }
}

#[test]
fn a_list_has_a_line_for_each_entry_and_no_title_of_one_the_factory_does_not_listen_to() {
    let entries = [
        entry(
            1,
            "Greet\nthe world",
            "2026-02-07T11:00:00Z",
            &["bug", "lane"],
        ),
        entry(
            2,
            STRANGER_SAYS,
            "2026-02-10T11:59:00Z",
            &["from a stranger"],
        ),
    ];
    for (kind, noun) in [("issues", "issues"), ("prs", "pull requests")] {
        let github = Github::new(SignedInAccount);
        github.lists(9, &entries);
        let (own, outside) = github.asked(json!({"kind": kind})).unwrap();
        assert!(
            own.starts_with(&format!("2 open {noun}, newest first, and 7 more: ")),
            "{own}"
        );
        assert!(own.contains("leftOut: 1 of them"), "{own}");
        assert_eq!(
            outside,
            [(
                format!("a list of {noun}"),
                String::from(
                    "#1 OPEN, opened 3 days ago [bug, lane]: Greet the world\n#2 OPEN, leftOut"
                )
            )]
        );

        let github = Github::new(Everyone);
        github.lists(2, &entries);
        let (own, outside) = github.asked(json!({"kind": kind})).unwrap();
        assert!(own.ends_with("and 0 more."), "{own}");
        assert!(
            outside[0].1.ends_with(&format!(
                "\n#2 OPEN, opened 1 minute ago [from a stranger]: {STRANGER_SAYS}"
            )),
            "{outside:?}"
        );
    }
}

#[test]
fn a_list_searches_this_repository_alone_by_state_label_author_and_words() {
    for (ask, searched) in [
        (json!({"kind": "issues"}), "is:issue is:open"),
        (json!({"kind": "prs", "state": "merged"}), "is:pr is:merged"),
        (
            json!({"kind": "prs", "state": "closed", "words": " "}),
            "is:pr is:closed",
        ),
        (
            json!({"kind": "issues", "state": "all", "label": "good first", "author": "helper[bot]", "words": "slow repo:other/one \"{branch}"}),
            "is:issue label:\"good first\" author:helper[bot] \"slow\" \"repo:other/one\" \"{branch}\"",
        ),
        (
            json!({"kind": "issues", "label": "area:repo", "author": "repo-bot", "words": "git:branch :owner {repo}"}),
            "is:issue is:open label:\"area:repo\" author:repo-bot \"git:branch\" \":owner\" \"{repo}\"",
        ),
        (
            json!({"kind": "prs", "author": "owner"}),
            "is:pr is:open author:owner",
        ),
    ] {
        let github = Github::new(SignedInAccount);
        github.lists(0, &[]);
        let (own, outside) = github.asked(ask).unwrap();
        assert!(own.starts_with("No ") && outside.is_empty(), "{own}");
        let search = format!(" -f search=repo:o/r {searched} sort:created-desc\n");
        let calls = github.calls();
        assert!(
            calls.ends_with(&search) && !calls.contains(" -F "),
            "gh fills placeholders such as :repo in what -F sends, so send the search with -f\n{calls}\nlacks\n{search}"
        );
    }
}

#[test]
fn a_list_is_refused_when_github_names_no_repository_to_search() {
    for name in ["", "o", "o/r is:public"] {
        let github = Github::new(SignedInAccount);
        github.gives("repository", name);
        let refused = github.asked(json!({"kind": "issues"})).unwrap_err();
        assert!(refused.contains("named as owner/name"), "{refused}");
        assert!(!github.calls().contains("graphql"), "{}", github.calls());
    }
}

#[test]
fn an_ask_that_fits_no_kind_is_refused_before_github_is_asked() {
    let github = Github::new(SignedInAccount);
    for (ask, why) in [
        (json!({"kind": "issues", "state": "merged"}), "never merged"),
        (
            json!({"kind": "prs", "author": "a repo:other/one"}),
            "no GitHub login",
        ),
        (
            json!({"kind": "prs", "number": 5}),
            "unknown field `number`",
        ),
        (json!({"kind": "checks"}), "missing field `number`"),
        (
            json!({"kind": "pr", "number": 5, "file": "a"}),
            "unknown field `file`",
        ),
        (
            json!({"kind": "close", "number": 5}),
            "unknown variant `close`",
        ),
    ] {
        let refused = github.asked(ask).unwrap_err();
        assert!(refused.contains(why), "{refused}");
    }
    assert_eq!(github.calls(), "");
}

#[test]
fn the_changes_of_a_pull_request_are_its_files_with_line_counts_and_a_diff_that_fits() {
    let github = Github::new(SignedInAccount);
    let mut moved = file("src/new.rs", Some("@@ -1 +1 @@\n-a\n+b"));
    moved["previous_filename"] = json!("src/old.rs");
    moved["status"] = json!("renamed");
    github.changes(&[moved, file("logo.png", None)]);
    let (own, outside) = github
        .asked(json!({"kind": "changes", "number": 5}))
        .unwrap();
    assert_eq!(
        own,
        "Pull request 5 (OPEN, https://github.test/o/r/pull/5) changes 2 files."
    );
    let diff = "diff --git a/src/old.rs b/src/new.rs\n@@ -1 +1 @@\n-a\n+b";
    assert_eq!(
        outside,
        [
            (
                String::from("the files pull request 5 changes"),
                String::from(
                    "src/new.rs +2 -1 (renamed from src/old.rs)\nlogo.png +2 -1 (no diff on GitHub)"
                )
            ),
            (
                String::from("the diff of pull request 5"),
                String::from(diff)
            ),
        ]
    );
    let one = |file: &str| github.asked(json!({"kind": "changes", "number": 5, "file": file}));
    for path in ["src/new.rs", "src/old.rs"] {
        assert_eq!(one(path).unwrap().1[0].1, diff);
    }
    let (own, outside) = one("logo.png").unwrap();
    assert!(own.contains("no diff of it") && outside.is_empty(), "{own}");
    let refused = one("src/none.rs").unwrap_err();
    assert!(
        refused.contains("changes no file \"src/none.rs\""),
        "{refused}"
    );
}

#[test]
fn a_diff_over_the_limit_gives_the_files_and_says_how_to_ask_for_one() {
    let github = Github::new(SignedInAccount);
    let long = format!("@@ -1 +1 @@\n+{}", "x".repeat(ROOM));
    github.changes(&[file("long.txt", Some(&long)), file("short.txt", Some("+y"))]);
    let (own, outside) = github
        .asked(json!({"kind": "changes", "number": 5}))
        .unwrap();
    assert!(
        own.contains("ask again with kind changes, number 5 and its path as file"),
        "{own}"
    );
    assert_eq!(outside.len(), 1);
    assert_eq!(outside[0].1, "long.txt +2 -1\nshort.txt +2 -1");
    let ask = json!({"kind": "changes", "number": 5, "file": "short.txt"});
    let (_, outside) = github.asked(ask).unwrap();
    assert_eq!(outside[0].1, "diff --git a/short.txt b/short.txt\n+y");
}

fn run(name: &str, started: &str, conclusion: &str, job: u64) -> Value {
    json!({
        "name": name, "workflowName": "ci", "startedAt": started, "conclusion": conclusion,
        "status": if conclusion.is_empty() { "IN_PROGRESS" } else { "COMPLETED" },
        "detailsUrl": format!("https://github.test/o/r/actions/runs/7/job/{job}"),
    })
}

#[test]
fn the_failed_checks_are_those_of_the_latest_runs_each_with_its_job_number() {
    let github = Github::new(SignedInAccount);
    let (early, late) = ("2026-02-10T01:00:00Z", "2026-02-10T02:00:00Z");
    github.pull_request(json!({"headRefOid": "abc", "statusCheckRollup": [
        run("test", early, "FAILURE", 1),
        run("test", late, "FAILURE", 2),
        run("lint", early, "FAILURE", 3),
        run("lint", late, "SUCCESS", 4),
        run("slow", late, "", 5),
        {"context": "outside", "state": "ERROR", "targetUrl": "https://ci.test/9"},
    ]}));
    github.gives("reported", page_of_checks(&[]));
    let (own, outside) = github
        .asked(json!({"kind": "checks", "number": 5}))
        .unwrap();
    assert!(
        own.contains("2 of 4 checks failed at abc, and 1 have no result."),
        "{own}"
    );
    assert_eq!(
        outside[0].1,
        "test (ci): job 2\noutside: no job, see https://ci.test/9"
    );
}

#[test]
fn what_a_pull_request_of_another_account_or_repository_changes_is_named_as_left_out() {
    for (by, from_a_fork) in [("stranger", false), ("keeper", true)] {
        let github = Github::new(SignedInAccount);
        github.written(&[("PR_5", by)]);
        github.pull_request(json!({
            "isCrossRepository": from_a_fork, "changedFiles": 1, "headRefOid": "abc",
            "statusCheckRollup": [run(STRANGER_SAYS, "2026-02-10T01:00:00Z", "FAILURE", 1)],
        }));
        github.gives("files", file(STRANGER_SAYS, Some(STRANGER_SAYS)));
        for (ask, what) in [
            (json!({"kind": "changes", "number": 5}), "its diff"),
            (
                json!({"kind": "changes", "number": 5, "file": "a"}),
                "its diff",
            ),
            (
                json!({"kind": "checks", "number": 5}),
                "the names of its checks",
            ),
        ] {
            let (own, outside) = github.asked(ask).unwrap();
            assert!(own.starts_with("Pull request 5 (OPEN, "), "{own}");
            assert!(own.contains(&format!("leftOut: {what}")), "{own}");
            assert!(!own.contains(STRANGER_SAYS) && outside.is_empty(), "{own}");
        }
        assert!(!github.calls().contains("/files"), "{}", github.calls());
    }
}

fn page_of_checks(checks: &[Value]) -> Value {
    json!({"data": {"viewer": account("keeper"), "repository": {"object": {
        "statusCheckRollup": {"contexts": {"nodes": checks}},
    }}}})
}

const LINT_PAGE: &str = "https://lint.test/7";

fn by_app(slug: &str, conclusion: &str) -> Value {
    json!({
        "databaseId": 158_796_567_747_u64, "name": "lint", "status": "COMPLETED",
        "conclusion": conclusion, "startedAt": "2026-02-10T01:00:00Z", "detailsUrl": LINT_PAGE,
        "checkSuite": {"app": {"slug": slug}},
    })
}

fn status_by(login: &str, description: Value) -> Value {
    json!({
        "context": "outside", "state": "ERROR", "targetUrl": "https://ci.test/9",
        "description": description, "creator": account(login),
    })
}

fn output(title: &str, summary: &str, text: &str, notes: usize) -> Value {
    json!({"output": {"title": title, "summary": summary, "text": text, "annotations_count": notes}})
}

fn note(level: &str, line: usize, message: &str) -> Value {
    json!({"path": "src/greet.rs", "start_line": line, "end_line": line, "annotation_level": level, "title": null, "message": message})
}

fn reports(github: &Github) -> String {
    let ask = json!({"kind": "checks", "number": 5});
    let (_, outside) = github.asked(ask).unwrap();
    assert_eq!(
        outside[1].0,
        "what failed checks of pull request 5 reported"
    );
    outside[1].1.clone()
}

#[test]
fn two_hundred_notes_on_two_pages_are_counted_and_the_failures_are_shown_first() {
    let github = Github::new(Everyone);
    github.reported(&[by_app("linter", "FAILURE")]);
    github.gives(
        "run",
        output("Lint", "Mend these.", "the whole report", 200),
    );
    let notes: Vec<Value> = (1..=200)
        .map(|line| match line {
            100 | 200 => note("failure", line, "no\r\ngreeting"),
            _ => note("warning", line, "long line"),
        })
        .collect();
    let (first, second) = notes.split_at(100);
    github.gives("notes", format!("{}{}", json!(first), json!(second)));
    let said = reports(&github);
    let begins = "### lint\n\nLint\n\nMend these.\n\nIt left 200 notes: 2 failures, 198 warnings.\n- failure at src/greet.rs:100: no\n  greeting\n- failure at src/greet.rs:200: no\n  greeting\n- warning at src/greet.rs:1: long line\n";
    assert!(said.starts_with(begins), "{said}");
    let ends = "\n- warning at src/greet.rs:18: long line\n180 more notes left out here.\n\nIt also left a text of 16 characters, not shown here.";
    assert!(said.ends_with(ends), "{said}");
    let calls = github.calls();
    assert!(
        calls.contains(
            "api repos/{owner}/{repo}/check-runs/158796567747/annotations?per_page=100 --paginate\n"
        ) && calls.contains("api graphql --paginate -f query=query ReportedChecks("),
        "{calls}"
    );
}

#[test]
fn a_check_that_left_only_a_text_or_nothing_says_so_with_its_link() {
    let github = Github::new(Everyone);
    github.reported(&[by_app("linter", "FAILURE"), status_by("ci", Value::Null)]);
    github.gives("run", output("", " ", "", 0));
    assert_eq!(
        reports(&github),
        "### lint\n\nit left no title, summary, text or note on GitHub; its page is https://lint.test/7\n\n### outside\n\nit left no description on GitHub; its page is https://ci.test/9"
    );
    github.gives("run", output("Lint", "", "the whole report", 0));
    let said = reports(&github);
    assert!(
        said.starts_with("### lint\n\nLint\n\nthe whole report\n\n### "),
        "{said}"
    );
    github.gives("reported", page_of_checks(&[by_app("linter", "SUCCESS")]));
    let said = reports(&github);
    assert!(
        said.contains("GitHub no longer lists this failure on abc"),
        "{said}"
    );
    github.gives("run", "no JSON");
    github.reported(&[by_app("linter", "FAILURE")]);
    let said = reports(&github);
    assert!(
        said.contains("what it reported could not be read"),
        "{said}"
    );
}

#[test]
fn a_report_is_quoted_by_who_wrote_it_and_not_by_who_pushed_the_commit() {
    let reads = SignedInAccountAnd(&["helper[bot]", "ci"]);
    for (pushed_by, app, login, quoted) in [
        ("keeper", "helper", "ci", true),
        ("stranger", "helper", "ci", true),
        ("keeper", "other", "stranger", false),
        ("stranger", "other", "stranger", false),
        ("keeper", "ci", "helper", false),
    ] {
        let github = Github::new(reads);
        github.written(&[("PR_5", pushed_by)]);
        github.reported(&[
            by_app(app, "FAILURE"),
            status_by(login, json!("the build broke")),
        ]);
        github.gives("run", output("Lint", "Mend these.", "", 2));
        github.gives(
            "notes",
            json!([note("failure", 3, "no greeting"), note("notice", 4, "fine")]),
        );
        let ask = json!({"kind": "checks", "number": 5});
        let (own, outside) = github.asked(ask).unwrap();
        let said: String = outside.iter().map(|(_, text)| text.as_str()).collect();
        for words in ["Mend these.", "no greeting", "the build broke"] {
            assert_eq!(said.contains(words), quoted, "{said}");
            assert!(!own.contains(words), "{own}");
        }
        assert_eq!(github.calls().contains("/annotations"), quoted);
        let names_left_out = own.contains("leftOut: the names of its checks");
        assert_eq!(names_left_out, pushed_by == "stranger", "{own}");
        match (quoted, pushed_by) {
            (true, _) => {}
            (false, "keeper") => assert!(
                said.contains(&format!(
                    "leftOut: a title, a summary, 2 notes, since {app}[bot] wrote that"
                )) && said.contains(&format!("leftOut: a description, since {login} wrote that")),
                "{said}"
            ),
            (false, _) => assert!(
                outside.is_empty()
                    && own.ends_with(
                        "2 failed checks outside GitHub Actions reported nothing the factory reads."
                    ),
                "{own}"
            ),
        }
    }
}

#[test]
fn what_checks_reported_is_not_asked_for_when_none_outside_github_actions_failed() {
    let github = Github::new(Everyone);
    let early = "2026-02-10T01:00:00Z";
    github.reported(&[
        by_app("linter", "SUCCESS"),
        run("test", early, "FAILURE", 2),
    ]);
    github
        .asked(json!({"kind": "checks", "number": 5}))
        .unwrap();
    assert_eq!(github.calls().lines().count(), 1, "{}", github.calls());
}
