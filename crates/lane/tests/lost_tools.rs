#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};

use lane::{
    Clock, Cx, Mode, Outcome, Programs, ReviewAsk, Reviewed, Said, Settled, Stop, Submitted,
};
use machines::unit::State;
use os::Observed;
use support::{
    CLAUDE_PROJECTS, Harness, SessionPlan, arg_after, ask, exited, fix_and_check, prompt_of,
    starts_of,
};
use tracker::{Tracker, Unit, UnitId};

const DROPPED: &str = "Connection closed";
const GONE: &str = r#"MCP server \"wf\" is not connected"#;

fn answered(calls: &[(&str, bool, &str)]) -> String {
    let mut said = String::new();
    for (n, (tool, failed, answer)) in calls.iter().enumerate() {
        said.push_str(&format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"t{n}","name":"{tool}","input":{{}}}}]}}}}
{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t{n}","is_error":{failed},"content":"{answer}"}}]}}}}
"#
        ));
    }
    said.push_str(r#"{"type":"result","subtype":"success","num_turns":3}"#);
    said
}

fn ends_after(calls: &[(&str, bool, &str)]) -> SessionPlan {
    SessionPlan {
        output: Some(answered(calls)),
        ..SessionPlan::ends(vec![exited(0)])
    }
}

fn loses_its_tools() -> SessionPlan {
    ends_after(&[
        ("mcp__wf__run_check", true, DROPPED),
        ("Bash", false, "all tests pass"),
        ("mcp__wf__submit", true, GONE),
    ])
}

fn wrote_the_greeting(plan: SessionPlan) -> SessionPlan {
    SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..plan
    }
}

fn work(harness: &Harness, program: lane::Program) -> Vec<Settled> {
    Tracker::new(&mut harness.store())
        .add("fix the greeting", "", "unit", harness.clock.now())
        .unwrap();
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_sessions = Some(1);
    setup.settings.tools_command = Some(vec![String::from("toy"), String::from("mcp")]);
    lane::work(
        &mut setup,
        &Programs::new().with("unit", program),
        Mode::UntilEmpty,
    )
    .unwrap()
}

#[test]
fn a_session_whose_tool_server_died_is_resumed_and_its_unit_lands_in_the_first_attempt() {
    let harness = Harness::new();
    harness.plan(wrote_the_greeting(loses_its_tools()));
    harness.plan(SessionPlan::says(Submitted::Done, "wrote the greeting"));
    let settled = work(&harness, fix_and_check);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    let unit = Tracker::new(&mut harness.store())
        .show(UnitId(1))
        .unwrap()
        .0;
    assert_eq!((unit.state, unit.attempt), (State::Done, 1));

    let starts = starts_of(&harness, "claude");
    assert_eq!(starts.len(), 2);
    let first = arg_after(&starts[0], "--session-id");
    assert!(first.is_some());
    assert_eq!(arg_after(&starts[1], "--resume"), first);
    assert_eq!(starts[1].dir, starts[0].dir);
    assert!(arg_after(&starts[1], "--mcp-config").is_some());
    let told = prompt_of(&starts[1]);
    for part in [
        "The tools are back now",
        "Do not start over",
        "`submit` tool (mcp__wf__submit)",
        "Checks: `tests`.",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert_eq!(
        support::git(&harness.origin, &["log", "-1", "--format=%s%n%b", "main"]),
        "unit 1: fix the greeting\nwrote the greeting",
        "what the first turn left is in the one commit of the work"
    );
}

#[test]
fn a_session_that_loses_its_tools_twice_is_resumed_once() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(wrote_the_greeting(loses_its_tools()));
    harness.plan(loses_its_tools());
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let (said, log) = support::captured(|| cx.session(&workspace, &ask("fix it")).unwrap());
    assert_eq!(said, Said::Silent);
    assert_eq!(starts_of(&harness, "claude").len(), 2);
    let resumed: Vec<_> = log
        .named("session.lost_its_tools")
        .iter()
        .map(|lost| lost["resumed"].clone())
        .collect();
    assert_eq!(resumed, ["true", "false"]);
    assert_eq!(
        tracker::sessions_since_requeue(&harness.sql(), claim.unit.id).unwrap(),
        1
    );

    harness.clock.advance(jiff::SignedDuration::from_mins(31));
    harness.expire();
    let second = harness.claim_next("lane");
    let told = Cx::new(&mut setup, &second)
        .previous_attempt()
        .unwrap()
        .unwrap();
    assert_eq!((told.attempt, told.said), (1, "silent"));
    let kept = told.kept.expect("the greeting was kept in a commit");
    assert_eq!(
        support::git(&harness.root, &["show", &format!("{kept}:greeting.txt")]),
        "hello, world"
    );
}

#[test]
fn a_session_is_not_resumed_when_its_tools_answered_last_or_its_conversation_is_gone() {
    let came_back = ends_after(&[
        ("mcp__wf__run_check", true, DROPPED),
        ("mcp__wf__run_check", false, "the check tests passed"),
    ]);
    let another_tool = ends_after(&[("mcp__other__read", true, DROPPED)]);
    for (plan, forgets) in [
        (came_back, false),
        (another_tool, false),
        (loses_its_tools(), true),
    ] {
        let harness = Harness::new();
        let claim = harness.claim("fix the greeting");
        harness.plan(SessionPlan {
            then: vec![
                Observed::Running {
                    pid: 5,
                    memory_in_use: None,
                },
                exited(0),
            ],
            ..plan
        });
        if forgets {
            let kept = harness.dir.path().join(CLAUDE_PROJECTS);
            harness.clock.on_sleep(move |_| {
                let _ = std::fs::remove_dir_all(&kept);
            });
        }
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let said = cx.session(&workspace, &ask("fix it")).unwrap();
        assert_eq!(said, Said::Silent);
        assert_eq!(starts_of(&harness, "claude").len(), 1);
    }
}

#[test]
fn a_lane_that_dies_while_the_resumed_session_runs_goes_on_with_it() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(wrote_the_greeting(loses_its_tools()));
    harness.plan(SessionPlan {
        then: vec![
            Observed::Running {
                pid: 5,
                memory_in_use: None,
            },
            exited(0),
        ],
        ..SessionPlan::says(Submitted::Done, "wrote the greeting")
    });
    let armed = AtomicBool::new(true);
    harness.clock.on_sleep(move |_| {
        if armed.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(support::CRASH);
        }
    });
    support::quiet_crashes();
    let run = || {
        let mut store = harness.store();
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            fix_and_check,
            &claim,
        )
    };
    assert!(catch_unwind(AssertUnwindSafe(run)).is_err());
    let settled = run();
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 2);
}

fn fix_and_review(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask("fix it"))? else {
        panic!("not done");
    };
    let review = ReviewAsk {
        prompt: String::from("Review the greeting."),
        read_first: Vec::new(),
        time_limit: jiff::SignedDuration::from_mins(10),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    };
    Ok(match cx.review(&workspace, &candidate, &review)? {
        Reviewed::Pass { report } => Outcome::Finished { note: report },
        other => Outcome::HandedBack {
            why: format!("{other:?}"),
        },
    })
}

#[test]
fn a_reviewer_whose_tool_server_died_is_resumed_and_gives_its_verdict() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan_review(loses_its_tools());
    harness.plan_review(SessionPlan::says(Submitted::Pass, "read it all"));
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_review,
        &claim,
    );
    assert!(
        matches!(&settled.ended, Ok(Outcome::Finished { note }) if note == "read it all"),
        "{settled:?}"
    );
    let starts = starts_of(&harness, "claude");
    let reviewer = arg_after(&starts[1], "--session-id");
    assert!(reviewer.is_some());
    assert_eq!(arg_after(&starts[2], "--resume"), reviewer);
    let told = prompt_of(&starts[2]);
    assert!(
        told.contains("The tools are back now") && told.contains("--outcome pass"),
        "{told}"
    );
}

#[test]
fn a_reviewer_that_changed_the_work_tree_is_not_resumed_when_it_loses_its_tools() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan_review(SessionPlan {
        greeting: Some(String::from("hello, reviewer")),
        ..loses_its_tools()
    });
    harness.plan_review(SessionPlan::says(Submitted::Pass, "read it all"));
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_and_review,
        &claim,
    );
    assert!(
        matches!(&settled.ended, Ok(Outcome::HandedBack { why })
            if why.contains("NoVerdict") && why.contains("the reviewer changed the work tree")),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "claude").len(), 2);
}
