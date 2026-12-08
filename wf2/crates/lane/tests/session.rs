#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Cx, Said, Submitted};
use os::{How, Observed};
use support::{Harness, SessionPlan, ask, ended, exited, starts_of};

fn said(plan: SessionPlan) -> (Said, Harness) {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(plan);
    harness.os.on_stop(|_| Some(Observed::Absent));
    let said = {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.poll = SignedDuration::from_mins(1);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let mut asked = ask("fix it");
        asked.time_limit = SignedDuration::from_mins(5);
        cx.session(&workspace, &asked).unwrap()
    };
    (said, harness)
}

#[test]
fn each_submitted_outcome_is_said_with_its_report() {
    let cases = [
        (
            Submitted::Cant,
            "no such API",
            Said::Cant {
                why: String::from("no such API"),
            },
        ),
        (
            Submitted::Needs,
            "which locale?",
            Said::Needs {
                question: String::from("which locale?"),
            },
        ),
        (
            Submitted::HandsBack,
            "the network is down",
            Said::HandsBack {
                why: String::from("the network is down"),
            },
        ),
    ];
    for (outcome, report, expected) in cases {
        let (said, harness) = said(SessionPlan::says(outcome, report));
        assert_eq!(said, expected);
        assert_eq!(
            support::git(
                &harness.root,
                &["rev-list", "--count", "origin/main..wf/task-1"]
            ),
            "0"
        );
    }
}

#[test]
fn a_second_submit_replaces_the_first() {
    let (said, _) = said(SessionPlan {
        greeting: None,
        submits: vec![
            (Submitted::Needs, String::from("first thought")),
            (Submitted::HandsBack, String::from("second thought")),
        ],
        then: vec![exited(0)],
        ..SessionPlan::default()
    });
    assert_eq!(
        said,
        Said::HandsBack {
            why: String::from("second thought")
        }
    );
}

#[test]
fn a_session_that_exits_0_without_submitting_is_silent() {
    let (said, _) = said(SessionPlan::ends(vec![exited(0)]));
    assert_eq!(said, Said::Silent);
}

#[test]
fn a_session_that_ends_any_other_way_without_submitting_is_lost_and_says_how() {
    let cases = [
        (vec![ended(How::Signaled { signal: 9 })], "signal 9"),
        (vec![ended(How::OutOfMemory)], "out of memory"),
        (vec![exited(3)], "exit code 3"),
        (
            vec![Observed::Running { pid: 4 }, Observed::Absent],
            "lost: vanished",
        ),
    ];
    for (then, how) in cases {
        let (said, _) = said(SessionPlan::ends(then));
        assert_eq!(
            said,
            Said::Lost {
                how: String::from(how)
            }
        );
    }
}

#[test]
fn a_session_past_its_time_limit_is_stopped_once_and_lost() {
    let (said, harness) = said(SessionPlan::ends(vec![Observed::Running { pid: 4 }]));
    assert_eq!(
        said,
        Said::Lost {
            how: String::from("ran past its limit of 5m")
        }
    );
    let session = &starts_of(&harness, "claude")[0];
    assert_eq!(harness.os.stops(), vec![session.name.clone()]);
    let note: String = harness
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'job' AND event = 'stop'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(note, "ran past its limit of 5m");
}

#[test]
fn a_done_session_with_nothing_to_commit_offers_the_branch_as_it_was() {
    let (said, harness) = said(SessionPlan::says(Submitted::Done, "nothing to change"));
    let Said::Done { candidate, report } = said else {
        panic!("not done");
    };
    assert_eq!(report, "nothing to change");
    assert_eq!(
        candidate.commit(),
        support::git(&harness.root, &["rev-parse", "origin/main"])
    );
}

fn launched_with_tools(worker: &dyn lane::Worker) -> (Vec<String>, String) {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::says(Submitted::Cant, "no"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, worker);
    setup.settings.tools_command = Some(vec![String::from("toy"), String::from("mcp")]);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    cx.session(&workspace, &ask("fix it")).unwrap();
    let command = harness.os.starts()[0].command.clone();
    let prompt =
        std::fs::read_to_string(harness.state_dir.join("prompts").join("t1.a1.s1.txt")).unwrap();
    (command, prompt)
}

#[test]
fn a_worker_that_speaks_mcp_gets_the_tools_server_and_a_prompt_that_names_the_submit_tool() {
    let (command, prompt) = launched_with_tools(&lane::ClaudeCode::new("haiku"));
    assert!(
        command.iter().any(|arg| arg == "--mcp-config"),
        "{command:?}"
    );
    assert!(command.iter().any(|arg| arg == "mcp__wf"), "{command:?}");
    assert!(
        prompt.contains("`submit` tool (mcp__wf__submit)"),
        "{prompt}"
    );
    assert!(prompt.contains("Checks: `tests`."), "{prompt}");
    assert!(!prompt.contains("--outcome"), "{prompt}");
}

#[test]
fn a_script_worker_keeps_the_submit_command_even_when_the_factory_serves_tools() {
    let script = lane::Script {
        command: vec![String::from("claude"), String::from("--scripted")],
    };
    let (command, prompt) = launched_with_tools(&script);
    assert_eq!(command, ["claude", "--scripted"]);
    assert!(prompt.contains("--outcome done"), "{prompt}");
    assert!(!prompt.contains("mcp__wf"), "{prompt}");
}
