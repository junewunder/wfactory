#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use jobs::JobId;
use lane::{
    BASH_COMMAND_CHARS, CallsWanted, OwnersServer, Reviewed, Reviewer, Said, SessionIds,
    TOOL_INPUT_CHARS, Transcript,
};
use serde_json::{Value, json};
use support::{captured, git};
use tracker::UnitId;

const PHRASE: &str = "plum-otter-lantern";
const SESSION: &str = "00000000-0000-4000-8000-000000000003";
const TYPED_AT: &str = "2026-01-02T03:00:00Z";

fn token() -> String {
    format!("ghp_{}", "Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5")
}

fn checkout(folder: &Path) {
    git(folder, &["init", "-q"]);
    std::fs::write(folder.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(folder.join(".env"), format!("PHRASE={PHRASE}\nPORT=5432\n")).unwrap();
}

fn transcript_line(calls: &[(&str, Value)]) -> String {
    let blocks: Vec<Value> = calls
        .iter()
        .map(|(name, input)| json!({"type": "tool_use", "name": name, "input": input}))
        .collect();
    json!({"type": "assistant", "timestamp": TYPED_AT, "message": {"content": blocks}}).to_string()
}

fn calls_with_secrets() -> Vec<(&'static str, Value)> {
    let token = token();
    let up_to_the_limit = |limit: usize, before: &str| {
        let shown_of_the_token = 10;
        "x".repeat(limit - before.chars().count() - shown_of_the_token)
    };
    let long_command = up_to_the_limit(BASH_COMMAND_CHARS, "echo  ");
    let long_text = up_to_the_limit(TOOL_INPUT_CHARS, r#"{"content":" "#);
    vec![
        (
            "Bash",
            json!({"command": format!("login {token} {PHRASE} -p 5432")}),
        ),
        (
            "Bash",
            json!({"command": format!("echo {long_command} {token} after")}),
        ),
        (
            "Write",
            json!({"content": format!("{long_text} {token} after")}),
        ),
        ("Write", json!({"api_key": "hunter2", "file_path": "a.txt"})),
    ]
}

fn assert_kept_without_secrets(kept: &[support::Fields]) {
    let inputs: Vec<&str> = kept.iter().map(|call| call["input"].as_str()).collect();
    assert_eq!(inputs.len(), 4);
    assert_eq!(inputs[0], "login (hidden) (hidden) -p 5432");
    for (input, limit) in [
        (inputs[1], BASH_COMMAND_CHARS),
        (inputs[2], TOOL_INPUT_CHARS),
    ] {
        assert_eq!(input.chars().count(), limit);
        let end: String = input.chars().skip(limit - 12).collect();
        assert_eq!(end, "x (hidden) a");
        assert!(!input.contains("ghp_"), "{input}");
    }
    assert_eq!(inputs[3], r#"{"api_key":"(hidden)","file_path":"a.txt"}"#);
}

#[test]
fn a_sessions_and_a_reviewers_calls_are_logged_without_their_secrets_and_cut_after_that() {
    let folder = tempfile::tempdir().unwrap();
    checkout(folder.path());
    let transcript: Transcript = lane::parse_stream_json(&transcript_line(&calls_with_secrets()));
    let submit_command = &[String::from("submit")];
    let ((), capture) = captured(|| {
        lane::log_session_ended(&lane::SessionEnded {
            unit: UnitId(1),
            attempt: 1,
            effect: 1,
            job: JobId(1),
            workspace: folder.path(),
            submit_command,
            said: &Said::Silent,
            transcript: &transcript,
        });
        lane::log_review_ended(&lane::ReviewEnded {
            unit: UnitId(1),
            attempt: 1,
            effect: 2,
            reviewed: &Reviewed::NoVerdict {
                why: String::from("fixture"),
            },
            session: None,
            diffed_from: None,
            what_else: None,
            reviewer: Some(Reviewer {
                job: JobId(2),
                workspace: folder.path(),
                submit_command,
                transcript: &transcript,
            }),
        });
    });
    assert_kept_without_secrets(&capture.named("session.tool"));
    assert_kept_without_secrets(&capture.named("review.tool"));
}

#[test]
fn an_owners_sessions_calls_are_logged_without_their_secrets() {
    let held = tempfile::tempdir().unwrap();
    let (repo, projects) = (held.path().join("repo"), held.path().join("projects"));
    std::fs::create_dir_all(&repo).unwrap();
    checkout(&repo);
    std::fs::create_dir_all(projects.join("-repo")).unwrap();
    std::fs::write(
        projects.join("-repo").join(format!("{SESSION}.jsonl")),
        transcript_line(&calls_with_secrets()),
    )
    .unwrap();
    let at = TYPED_AT.parse().unwrap();
    let ((), capture) = captured(|| {
        OwnersServer {
            owner_session: "fixture",
            ids: &SessionIds {
                session: Some(SESSION.into()),
                thread: None,
                codex_thread: None,
                parent: None,
                t3_home: None,
                claude_projects: Some(projects.clone()),
            },
            session_lock: Ok(()),
            checkout: &repo,
            state_dir: held.path(),
            ran: CallsWanted::between(at, at),
        }
        .log_its_end();
    });
    assert_kept_without_secrets(&capture.named("owner_session.tool"));
}
