#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use mining::{Counted, FrictionName, StateLog, friction};
use serde_json::json;
use tracing_subscriber::layer::SubscriberExt;
use wf::report::Step;

struct Ran<'a> {
    step: Step,
    commands: &'a [&'a str],
}

fn worked<'a>(commands: &'a [&'a str]) -> Ran<'a> {
    Ran {
        step: Step::Session,
        commands,
    }
}

fn state_with(sessions: &[Ran<'_>]) -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    wf::add_unit(state.path(), "made-up unit", "", "trial").unwrap();
    let (layer, guard) = logdb::open(&wf::log_path(state.path()), String::from("test"), |error| {
        panic!("{error}")
    })
    .unwrap();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
        for (ran, job) in sessions.iter().zip(10..) {
            let transcript: Vec<String> = ran
                .commands
                .iter()
                .map(|command| {
                    json!({"type": "assistant", "message": {"content": [
                        {"type": "tool_use", "name": "Bash", "input": {"command": command}}
                    ]}})
                    .to_string()
                })
                .collect();
            let transcript = lane::parse_stream_json(&transcript.join("\n"));
            let (unit, job_id, workspace) = (tracker::UnitId(1), jobs::JobId(job), Path::new("/w"));
            match ran.step {
                Step::Session => lane::log_session_ended(&lane::SessionEnded {
                    unit,
                    attempt: 1,
                    effect: job,
                    job: job_id,
                    workspace,
                    submit_command: &[],
                    said: &lane::Said::Silent,
                    transcript: &transcript,
                }),
                Step::Review => lane::log_review_ended(&lane::ReviewEnded {
                    unit,
                    attempt: 1,
                    effect: job,
                    reviewed: &lane::Reviewed::NoVerdict {
                        why: String::from("fixture"),
                    },
                    session: None,
                    diffed_from: None,
                    reviewer: Some(lane::Reviewer {
                        job: job_id,
                        workspace,
                        submit_command: &[],
                        transcript: &transcript,
                    }),
                }),
            }
        }
    });
    drop(guard);
    state
}

fn count(state: &Path, name: &str) -> Counted {
    let name: FrictionName = name.parse().unwrap();
    StateLog::open(state)
        .unwrap()
        .count_in_worker_sessions(&name)
        .unwrap()
}

fn name_of_just_check() -> String {
    let state = state_with(&[worked(&["just check"; 2])]);
    let calls = StateLog::open(state.path())
        .unwrap()
        .calls(None, &[])
        .unwrap();
    friction(&calls).friction[0].name.clone()
}

#[test]
fn a_single_match_counts_and_a_session_that_made_no_call_changes_nothing() {
    let state = state_with(&[
        worked(&[]),
        worked(&["just check", "git status"]),
        worked(&["git diff"]),
    ]);
    assert_eq!(
        count(state.path(), &name_of_just_check()),
        Counted {
            matching: Some(1),
            calls: Some(3)
        }
    );
    assert_eq!(
        count(state.path(), "detour:jobs-directory-search"),
        Counted {
            matching: Some(0),
            calls: Some(3)
        }
    );
}

#[test]
fn a_reviewers_calls_are_not_the_workers() {
    let state = state_with(&[
        worked(&["just check"]),
        Ran {
            step: Step::Review,
            commands: &["just check"; 4],
        },
    ]);
    assert_eq!(
        count(state.path(), &name_of_just_check()),
        Counted {
            matching: Some(1),
            calls: Some(1)
        }
    );
}

#[test]
fn what_the_log_cannot_tell_is_unknown_and_not_zero() {
    let name = name_of_just_check();
    for silent in [&[][..], &[worked(&[])]] {
        assert_eq!(count(state_with(silent).path(), &name), Counted::default());
    }

    let cut = "x".repeat(lane::BASH_COMMAND_CHARS + 1);
    let state = state_with(&[worked(&["just check"]), worked(&[&cut])]);
    assert_eq!(
        count(state.path(), &name),
        Counted {
            matching: None,
            calls: Some(2)
        }
    );

    let state = state_with(&[worked(&["just check"; 3])]);
    rusqlite::Connection::open(wf::log_path(state.path()))
        .unwrap()
        .execute(
            "DELETE FROM event WHERE id = (SELECT MAX(id) FROM event WHERE name = 'session.tool')",
            [],
        )
        .unwrap();
    assert_eq!(count(state.path(), &name), Counted::default());
}

#[test]
fn only_a_name_friction_list_could_give_is_taken() {
    for name in [
        "command:1a2b3c4d",
        "inline-script:00000000",
        "detour:assignment-reread",
        "detour:jobs-directory-search",
    ] {
        assert_eq!(name.parse::<FrictionName>().unwrap().as_str(), name);
    }
    for other in [
        "",
        "just check",
        "command:just check",
        "command:1A2B3C4D",
        "command:1a2b3c4d5",
        "detour:1a2b3c4d",
        "detour:jobs-directory",
        "shell:1a2b3c4d",
    ] {
        let refused = other.parse::<FrictionName>().unwrap_err().to_string();
        assert!(refused.contains("friction list"), "{refused}");
    }
}
