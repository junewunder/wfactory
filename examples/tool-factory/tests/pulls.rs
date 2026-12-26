#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const PULLS_ENV: &str = "TOOL_FACTORY_PULLS";
const LISTED: &str =
    "  pr                Ask about a pull request of this repository, or the issue behind it";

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
        json!(["show", "rules", "issue"])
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

#[test]
fn an_issue_with_a_long_discussion_fits_one_answer_that_wf_does_not_cut() {
    let world = World::new();
    let url = "https://github.com/o/r/issues/42";
    let empty = json!({"nodes": [], "totalCount": 0});
    let page = json!({"totalCount": 0, "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": []});
    let comments: Vec<Value> = (1..=300)
        .map(|n| {
            json!({
                "id": format!("IC_{n}"), "author": {"login": "ada"}, "authorAssociation": "NONE",
                "body": format!("comment-{n}-says\r\nhello\u{7}"), "createdAt": "2026-01-01T03:04:05Z",
                "includesCreatedEdit": false, "url": format!("{url}#issuecomment-{n}"),
            })
        })
        .collect();
    let answer = json!({
        "data": {
            "node": {"authorAssociation": "OWNER"},
            "repository": {"issueOrPullRequest": {
                "__typename": "Issue", "url": url, "assignedActors": page, "closedByPullRequestsReferences": page,
            }},
        },
        "id": "I_42", "number": 42, "title": "Say hello", "body": "Greet the reader.", "state": "OPEN", "url": url,
        "labels": [], "parent": null, "subIssues": empty, "blockedBy": empty, "blocking": empty, "comments": comments,
    });
    std::fs::write(world.dir.path().join("answer"), answer.to_string()).unwrap();
    let call = json!({"name": "pr", "arguments": {"verb": "issue", "issue": "42"}});
    let answered = world.asked("tools/call", call, true);
    let text = answered["content"][0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("Issue #42 (Say hello): open, with no open blocker"),
        "{text}"
    );
    assert!(
        text.contains("Greet the reader.") && text.contains("comment-300-says"),
        "{text}"
    );
    assert!(
        text.contains("older left out for lack of room") && !text.contains("wf left out"),
        "{text}"
    );
    assert!(text.len() > wf::ANSWER_LIMIT_BYTES / 2, "{}", text.len());
}
