#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const PULLS_ENV: &str = "TOOL_FACTORY_PULLS";
const MERGES_ENV: &str = "TOOL_FACTORY_MERGES";
const LISTED: &str = "  pr                Ask about a pull request of this repository";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        World::where_it(json!({}))
    }

    fn where_it(stands: Value) -> World {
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
        let mut answer = json!({"data": {"repository": {"pullRequest": {
            "id": "PR_7", "number": 7, "url": "https://github.com/o/r/pull/7", "title": "Fix the lamp",
            "state": "OPEN", "isDraft": true, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
            "reviewDecision": null, "headRefOid": "c1", "baseRefName": "main",
            "author": {"__typename": "User", "login": "ada"},
            "reviewRequests": empty, "latestOpinionatedReviews": empty, "reviewThreads": empty,
            "commits": {"nodes": []}, "baseRef": null,
            "isInMergeQueue": false, "mergeCommit": null, "autoMergeRequest": null,
        }}}});
        for (field, value) in stands.as_object().unwrap() {
            answer["data"]["repository"]["pullRequest"][field] = value.clone();
        }
        std::fs::write(dir.path().join("answer"), answer.to_string()).unwrap();
        os::write_program(
            programs.join("gh"),
            format!("#!/bin/sh\ncase \"$*\" in *compare*) echo behind; exit 0;; esac\nexec cat '{}/answer'\n", dir.path().display()),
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
            .env_remove(PULLS_ENV)
            .env_remove(MERGES_ENV);
        for name in [
            "WF_UNIT",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "T3CODE_THREAD_ID",
            "CLAUDE_CODE_SESSION_ID",
            "CODEX_THREAD_ID",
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

    fn head_moves_to(&self, head: &str) {
        let file = self.dir.path().join("answer");
        let mut answer: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        answer["data"]["repository"]["pullRequest"]["headRefOid"] = json!(head);
        std::fs::write(file, answer.to_string()).unwrap();
    }

    fn asked(&self, method: &str, params: Value, pulls: bool) -> Value {
        World::asked_of(self.command(&["mcp"], pulls), method, params)
    }

    fn asked_of(mut server: Command, method: &str, params: Value) -> Value {
        let mut server = server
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
        json!(["show", "rules", "merge"])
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
fn a_merge_exits_zero_only_once_it_is_merged_and_by_default_leaves_it_to_the_person() {
    let merged = json!({"state": "MERGED", "mergeCommit": {"oid": "m1"}});
    let queued = json!({"isInMergeQueue": true});
    for (stands, code, says) in [
        (merged, 0, "#7 is merged already: m1 is on main"),
        (queued, 3, "#7 is queued, not merged"),
        (json!({}), 1, "in this factory the person merges"),
    ] {
        let world = World::where_it(stands);
        let ran = world.command(&["pr", "merge", "7"], true).output().unwrap();
        let said = [ran.stdout.as_slice(), ran.stderr.as_slice()].concat();
        let said = String::from_utf8(said).unwrap();
        assert_eq!(ran.status.code(), Some(code), "{said}");
        assert!(said.contains(says), "{said}");
    }
}

#[test]
fn one_call_lets_sessions_merge_and_never_one_that_works_a_unit() {
    let world = World::new();
    let asked = |unit: Option<&str>| {
        let mut command = world.command(&["pr", "merge", "7"], true);
        command.env(MERGES_ENV, "1");
        command.envs(unit.map(|unit| (lane::WF_UNIT, unit)));
        let ran = command.output().unwrap();
        assert_eq!(ran.status.code(), Some(1), "{ran:?}");
        String::from_utf8(ran.stderr).unwrap()
    };
    let refused = asked(None);
    assert!(
        refused.contains("it is a draft: mark it ready"),
        "{refused}"
    );
    let refused = asked(Some("4"));
    assert!(refused.contains("leave the merge to wf"), "{refused}");
}

#[derive(Debug, Clone, Copy)]
enum By {
    Command,
    Tool,
}

struct CodexSession<'a> {
    world: &'a World,
    thread: &'a str,
    server_has: &'a [(&'a str, &'a str)],
    shell_also_has: &'a [(&'a str, &'a str)],
}

impl CodexSession<'_> {
    fn pr(&self, verb: &str, by: By) -> String {
        let set = |args: &[&str]| {
            let mut command = self.world.command(args, true);
            command.env(MERGES_ENV, "1");
            command.envs(self.server_has.iter().copied());
            command
        };
        match by {
            By::Command => {
                let mut command = set(&["pr", verb, "7"]);
                command.envs(self.shell_also_has.iter().copied());
                command.env(lane::CODEX_THREAD_VAR, self.thread);
                let ran = command.output().unwrap();
                String::from_utf8([ran.stdout, ran.stderr].concat()).unwrap()
            }
            By::Tool => {
                let call = json!({
                    "name": "pr", "arguments": {"verb": verb, "number": 7},
                    "_meta": {"threadId": self.thread},
                });
                let answer = World::asked_of(set(&["mcp"]), "tools/call", call);
                answer["content"][0]["text"].as_str().unwrap().to_owned()
            }
        }
    }
}

#[test]
fn a_codex_session_merges_only_the_commit_it_was_shown_itself_by_command_or_tool() {
    let in_t3 = [(lane::T3_THREAD_VAR, "t3")];
    let below_claude = [(lane::CLAUDE_SESSION_VAR, "claude")];
    for (server_has, shell_also_has) in [
        (&[][..], &[][..]),
        (&in_t3[..], &[][..]),
        (&[][..], &below_claude[..]),
        (&[][..], &in_t3[..]),
    ] {
        for (shown_by, merged_by) in [
            (By::Command, By::Command),
            (By::Command, By::Tool),
            (By::Tool, By::Command),
            (By::Tool, By::Tool),
        ] {
            let world = World::new();
            let session = |thread| CodexSession {
                world: &world,
                thread,
                server_has,
                shell_also_has,
            };
            let (one, other) = (session("one"), session("other"));
            one.pr("show", shown_by);
            world.head_moves_to("c2");
            other.pr("show", shown_by);
            let by_hand = world.command(&["pr", "show", "7"], true).output().unwrap();
            assert!(by_hand.status.success(), "{by_hand:?}");

            let case = format!("{server_has:?} {shell_also_has:?} {shown_by:?} {merged_by:?}");
            let refused = one.pr("merge", merged_by);
            assert!(
                refused.contains("commits were pushed since it was last shown to this session, and its head went from c1 to c2"),
                "{case}: {refused}"
            );
            let goes_on = other.pr("merge", merged_by);
            assert!(
                goes_on.contains("it is a draft: mark it ready"),
                "{case}: {goes_on}"
            );
        }
    }
}
