#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const PULLS_ENV: &str = "TOOL_FACTORY_PULLS";
const LISTED: &str = "  pr                Open a pull request of this repository, or ask about one";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let init = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(init.success());
        let programs = dir.path().join("programs");
        std::fs::create_dir(&programs).unwrap();
        let empty = json!({"totalCount": 0, "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": []});
        let answer = json!({"data": {"repository": {"pullRequest": {
            "id": "PR_7", "number": 7, "url": "https://github.com/o/r/pull/7", "title": "Fix the lamp",
            "state": "OPEN", "isDraft": true, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
            "reviewDecision": null, "headRefOid": "c1", "baseRefName": "main",
            "author": {"__typename": "User", "login": "ada"},
            "reviewRequests": empty, "latestOpinionatedReviews": empty, "reviewThreads": empty,
            "commits": {"nodes": []}, "baseRef": null,
        }}}});
        std::fs::write(dir.path().join("answer"), answer.to_string()).unwrap();
        os::write_program(
            programs.join("gh"),
            format!("#!/bin/sh\nexec cat '{}/answer'\n", dir.path().display()),
        )
        .unwrap();
        World { dir }
    }

    fn command(&self, args: &[&str], pulls: bool) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_tool-factory"), self.dir.path());
        let path = std::env::var("PATH").unwrap();
        command
            .args(args)
            .current_dir(self.dir.path())
            .env(
                "PATH",
                format!("{}/programs:{path}", self.dir.path().display()),
            )
            .env(lane::GITHUB_FILE_ENV, self.dir.path().join("github.json"))
            .env_remove(PULLS_ENV);
        for name in [
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "T3CODE_THREAD_ID",
            "CLAUDE_CODE_SESSION_ID",
        ] {
            command.env_remove(name);
        }
        if pulls {
            command.env(PULLS_ENV, "1");
        }
        command
    }

    fn help(&self, pulls: bool) -> String {
        let output = self.command(&["--help"], pulls).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn asked(&self, method: &str, params: Value, pulls: bool) -> Value {
        let mut server = self
            .command(&["mcp"], pulls)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let asked = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut stdin = server.stdin.take().unwrap();
        writeln!(stdin, "{asked}").unwrap();
        let mut said = String::new();
        BufReader::new(server.stdout.take().unwrap())
            .read_line(&mut said)
            .unwrap();
        drop(stdin);
        let output: Output = server.wait_with_output().unwrap();
        let reply: Value =
            serde_json::from_str(&said).unwrap_or_else(|_| panic!("{said:?} {output:?}"));
        reply["result"].clone()
    }

    fn tools(&self, pulls: bool) -> Vec<Value> {
        self.asked("tools/list", json!({}), pulls)["tools"]
            .as_array()
            .unwrap()
            .clone()
    }
}

#[test]
fn one_call_adds_one_command_and_one_tool_and_without_it_nothing_else_differs() {
    let world = World::new();
    let without = world.help(false);
    let mut lines: Vec<String> = world.help(true).lines().map(str::to_owned).collect();
    let words = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
    let before = lines.len();
    lines.retain(|line| words(line) != words(LISTED));
    assert_eq!(lines.len(), before - 1);
    assert_eq!(lines, without.lines().collect::<Vec<_>>());

    let mut tools = world.tools(true);
    let added = tools
        .iter()
        .position(|tool| tool["name"] == "pr")
        .expect("the call adds the tool pr");
    let pr = tools.remove(added);
    assert_eq!(
        pr["inputSchema"]["properties"]["verb"]["enum"],
        json!(["show", "rules", "open"])
    );
    assert_eq!(tools, world.tools(false));
}

#[test]
fn the_command_and_the_tool_give_one_answer_from_the_factorys_own_gh() {
    let world = World::new();
    let ran = world.command(&["pr", "show", "7"], true).output().unwrap();
    assert!(ran.status.success(), "{ran:?}");
    let by_hand = String::from_utf8(ran.stdout).unwrap();
    assert!(
        by_hand.contains("- the author, ada: it is a draft: mark it ready"),
        "{by_hand}"
    );
    let call = json!({"name": "pr", "arguments": {"verb": "show", "number": 7}});
    let answered = world.asked("tools/call", call.clone(), true);
    assert_eq!(answered["isError"], false, "{answered}");
    assert_eq!(answered["content"][0]["text"], by_hand.trim_end());

    let kept = json!({"as_of": "2026-01-02T03:04:05Z", "texts": []});
    std::fs::write(
        world.dir.path().join(".wf").join(lane::KEPT_TEXTS_FILE),
        kept.to_string(),
    )
    .unwrap();
    let refused = world.asked("tools/call", call, true);
    assert_eq!(refused["isError"], true, "{refused}");
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let ran = Command::new("git")
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{args:?} {ran:?}");
}

fn github_for_a_new_pull_request() -> Vec<(&'static str, Value)> {
    let none = json!({"totalCount": 0, "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": []});
    let of = |repository: Value| json!({"data": {"repository": repository, "nodes": []}});
    vec![
        (
            "RepositoryAsks",
            of(json!({
                "nameWithOwner": "o/r", "url": "https://github.com/o/r", "mergeCommitAllowed": true,
                "squashMergeAllowed": true, "rebaseMergeAllowed": true, "webCommitSignoffRequired": false,
                "defaultBranchRef": {"name": "main", "target": {"oid": "0123456789abcdef"}}, "ref": null,
            })),
        ),
        (
            "FoldersOfTheBase",
            of(json!({"root": null, "github": null, "docs": null})),
        ),
        (
            "FoldersOfTheOwner",
            of(json!({"owner": {"repository": null}})),
        ),
        (
            "RulesOfTheBranch",
            of(json!({"ref": {"refUpdateRule": null, "rules": none}})),
        ),
        ("LatestMerged", of(json!({"pullRequests": none}))),
        (
            "PullRequestsOfBranch",
            json!({"data": {"head": {"nameWithOwner": "o/r"}, "repository": {"pullRequests": none}}}),
        ),
        (
            "protected",
            json!({"protected": false, "protection": {"enabled": false}}),
        ),
    ]
}

impl World {
    fn with_a_change_to_open() -> World {
        let world = World::new();
        let root = world.dir.path();
        git(root, &["init", "-q", "--bare", "-b", "main", "o.git"]);
        let bare = format!("url.{}/o.git.insteadOf", root.display());
        let address = "https://github.com/o/r.git";
        git(root, &["config", &bare, address]);
        git(root, &["remote", "add", "origin", address]);
        std::fs::write(root.join(".git/info/exclude"), "*\n").unwrap();
        for (branch, notes) in [("main", "two"), ("notes", "three")] {
            git(root, &["switch", "-q", "-C", branch]);
            std::fs::write(root.join("notes.txt"), notes).unwrap();
            git(root, &["add", "-f", "notes.txt"]);
            git(root, &["commit", "-q", "-m", notes]);
        }
        git(root, &["push", "-q", "origin", "main"]);
        let mut queries = Vec::new();
        for (query, answer) in github_for_a_new_pull_request() {
            std::fs::write(root.join(query), answer.to_string()).unwrap();
            queries.push(query);
        }
        os::write_program(
            root.join("programs/gh"),
            format!(
                "#!/bin/sh\ncd '{}'\nif [ \"$1\" = pr ]; then\n  for given in \"$@\"; do body=$given; done\n  printf %s \"$body\" > body\n  echo https://github.com/o/r/pull/7\n  exit 0\nfi\nasked=protected\nfor query in {}; do\n  case \"$*\" in *\"query $query(\"*) asked=$query;; esac\ndone\nexec cat \"$asked\"\n",
                root.display(),
                queries.join(" ")
            ),
        )
        .unwrap();
        world
    }

    fn part_of_wf(&self) -> String {
        let file = self.dir.path().join("body");
        let body = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_file(file).unwrap();
        let (_, part) = body.split_once(pulls::CHECKED_STARTS).unwrap();
        part.split_once(pulls::CHECKED_ENDS).unwrap().0.to_owned()
    }
}

#[test]
fn a_session_that_says_all_passes_after_a_check_failed_opens_a_pull_request_that_says_it_failed() {
    let world = World::with_a_change_to_open();
    let checked = world
        .command(&["run-check", "has_notes"], true)
        .output()
        .unwrap();
    assert!(!checked.status.success(), "{checked:?}");

    let texts = [
        ("What changed", "Everything passes"),
        ("Why", "To count"),
        ("How to try it", "Read it"),
    ];
    let sections = texts.map(|(heading, text)| format!("{heading}={text}"));
    let mut args = vec!["pr", "open", "--title", "Count to three"];
    for section in &sections {
        args.extend(["--section", section]);
    }
    let of_a_unit = world
        .command(&args, true)
        .env("WF_UNIT", "4")
        .output()
        .unwrap();
    let why = String::from_utf8(of_a_unit.stderr).unwrap();
    assert!(!of_a_unit.status.success(), "{why}");
    assert!(why.contains("wf opens and describes itself"), "{why}");
    assert!(!world.dir.path().join("body").exists());

    for held in [
        &["tracker", "add", "--kind", "notes", "Write done"][..],
        &["tracker", "claim", "--holder", "claude-session-holding"],
    ] {
        let ran = world.command(held, true).output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }
    let holding = world
        .command(&args, true)
        .env("CLAUDE_CODE_SESSION_ID", "holding")
        .output()
        .unwrap();
    let why = String::from_utf8(holding.stderr).unwrap();
    assert!(!holding.status.success(), "{why}");
    assert!(why.contains("wf opens and describes itself"), "{why}");
    assert!(!world.dir.path().join("body").exists());

    let ran = world.command(&args, true).output().unwrap();
    assert!(ran.status.success(), "{ran:?}");
    let by_hand = world.part_of_wf();
    assert!(by_hand.contains("`has_notes`: failed at"), "{by_hand}");
    assert!(!by_hand.contains("Everything passes"), "{by_hand}");

    let sections = texts.map(|(heading, text)| json!({"heading": heading, "text": text}));
    let arguments = json!({"verb": "open", "title": "Count to three", "sections": sections});
    let call = json!({"name": "pr", "arguments": arguments});
    let answered = world.asked("tools/call", call, true);
    assert_eq!(answered["isError"], false, "{answered}");
    assert_eq!(world.part_of_wf(), by_hand);
}
