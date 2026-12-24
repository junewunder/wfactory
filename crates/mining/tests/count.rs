#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use mining::{Counted, FrictionName, StateLog, friction};
use serde_json::json;
use tracing_subscriber::layer::SubscriberExt;
use wf::report::Step;

struct Ran<'a> {
    step: Step,
    commands: &'a [&'a str],
    starts: usize,
    logged_its_end: bool,
}

fn worked<'a>(commands: &'a [&'a str]) -> Ran<'a> {
    Ran {
        step: Step::Session,
        commands,
        starts: 1,
        logged_its_end: true,
    }
}

fn only_started(step: Step) -> Ran<'static> {
    Ran {
        step,
        commands: &[],
        starts: 1,
        logged_its_end: false,
    }
}

fn log_start(step: Step, job: i64) {
    let kind = match step {
        Step::Session => "session",
        Step::Review => "review",
    };
    let _step = tracing::info_span!("step", kind).entered();
    tracing::info!(name: "worker.selected", job, "worker.selected");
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
            for _ in 0..ran.starts {
                log_start(ran.step, job);
            }
            if !ran.logged_its_end {
                continue;
            }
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
                    what_else: None,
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
            ..worked(&["just check"; 4])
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

    let state = state_with(&[worked(&["just check", &cut])]);
    assert_eq!(
        count(state.path(), &name),
        Counted {
            matching: None,
            calls: Some(2)
        },
        "a match elsewhere in its session does not say what a cut call held"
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
fn an_unknown_offer_hides_the_matches_and_not_how_many_calls_there_were() {
    let state = state_with(&[worked(&["just check", "git status"])]);
    assert_eq!(
        count(state.path(), "detour:offered-command-in-shell"),
        Counted {
            matching: None,
            calls: Some(2)
        }
    );
}

#[test]
fn a_worker_session_that_never_logged_its_end_makes_both_counts_unknown() {
    let name = name_of_just_check();
    let whole = || worked(&["just check", "git status"]);
    let state = state_with(&[whole(), only_started(Step::Session)]);
    assert_eq!(count(state.path(), &name), Counted::default());

    let resumed = Ran {
        starts: 2,
        ..whole()
    };
    let state = state_with(&[resumed, only_started(Step::Review)]);
    assert_eq!(
        count(state.path(), &name),
        Counted {
            matching: Some(1),
            calls: Some(2)
        },
        "a resumed session has one end, and a reviewer's calls are not counted"
    );
}

#[test]
fn only_a_name_friction_list_could_give_is_taken() {
    for name in [
        "command:1a2b3c4d",
        "inline-script:00000000",
        "detour:assignment-reread",
        "detour:jobs-directory-search",
        "detour:offered-command-in-shell",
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
