#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Cx, HowItRan, Mode, Outcome, Programs, Ran, Run, Settle, Stop};
use machines::task::State;
use os::Observed;
use support::{GREETING, Harness, effects, exited, starts_of};
use tracker::{Task, TaskId, Tracker};

const BUILT: &str = "built.txt";

fn run_of(command: &str) -> Run {
    Run {
        name: command.to_owned(),
        command: vec![command.to_owned()],
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
    }
}

fn build_and_finish(cx: &mut Cx<'_>, _task: &Task) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ran = cx.run(&workspace, run_of("build"))?;
    Ok(Outcome::Finished {
        note: format!("build {}", ran.how),
    })
}

fn publish_and_finish(cx: &mut Cx<'_>, _task: &Task) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ran = cx.run(&workspace, run_of("publish"))?;
    if !ran.succeeded() {
        return Ok(Outcome::Cant {
            why: format!("publish {}", ran.how),
        });
    }
    Ok(Outcome::Finished {
        note: String::from("published"),
    })
}

fn add(harness: &Harness, title: &str) {
    Tracker::new(&mut harness.store())
        .add(title, "", "task", lane::Clock::now(&*harness.clock))
        .unwrap();
}

fn work(harness: &Harness, program: lane::Program) -> Vec<lane::Settled> {
    let mut store = harness.store();
    lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("task", program),
        Mode::UntilEmpty,
    )
    .unwrap()
}

fn task(harness: &Harness) -> Task {
    Tracker::new(&mut harness.store())
        .show(TaskId(1))
        .unwrap()
        .0
}

fn writes_built(harness: &Harness) {
    harness.check_does("build", |spec| {
        std::fs::write(spec.dir.join(BUILT), "built\n").unwrap();
        std::fs::write(&spec.output, "compiled 3 files\n").unwrap();
        vec![exited(0)]
    });
}

#[test]
fn a_program_that_runs_a_command_and_finishes_is_done_with_nothing_landed() {
    let harness = Harness::new();
    add(&harness, "publish the docs");
    harness.check_does("publish", |spec| {
        std::fs::write(&spec.output, "uploaded\n").unwrap();
        vec![exited(0)]
    });
    let remote_before = support::remote_head(&harness);
    let settled = work(&harness, publish_and_finish);
    assert_eq!(settled.len(), 1);
    assert_eq!(
        settled[0].settle,
        Settle::Finish {
            note: String::from("finished: published")
        }
    );
    assert_eq!(settled[0].outcome_name(), "finished");
    assert_eq!(task(&harness).state, State::Done);
    assert_eq!(support::remote_head(&harness), remote_before);
    assert_eq!(
        effects(&harness),
        vec![
            (1, 0, String::from("workspace"), true),
            (1, 1, String::from("run"), true),
        ]
    );
    let started = starts_of(&harness, "publish");
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].env["WF_TASK"], "1");
    assert_eq!(started[0].env["WF_ATTEMPT"], "1");
    let left = support::git(
        &harness.root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/wf/",
            "refs/heads/wf/",
        ],
    );
    assert!(
        left.is_empty(),
        "a finished task that left nothing keeps no refs: {left}"
    );
}

#[test]
fn a_program_that_finishes_with_a_changed_tree_keeps_the_change_on_its_branch_and_lands_nothing() {
    let harness = Harness::new();
    add(&harness, "build the site");
    writes_built(&harness);
    let remote_before = support::remote_head(&harness);
    let settled = work(&harness, build_and_finish);
    assert_eq!(
        settled[0].settle,
        Settle::Finish {
            note: String::from("finished: build exit 0")
        }
    );
    assert_eq!(task(&harness).state, State::Done);
    assert_eq!(support::remote_head(&harness), remote_before);
    assert_eq!(
        support::git(&harness.origin, &["branch", "--list", "wf/*"]),
        "",
        "nothing is pushed to the remote"
    );
    assert_eq!(
        support::git(&harness.root, &["show", &format!("wf/task-1:{BUILT}")]),
        "built"
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["log", "-1", "--format=%s%n%n%b", "wf/task-1"]
        ),
        "task 1: build the site\n\nWork left by attempt 1, whose program finished without landing: build exit 0."
    );
    let mut store = harness.store();
    lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert_eq!(
        support::git(&harness.root, &["show", &format!("wf/task-1:{BUILT}")]),
        "built",
        "tidy keeps a done task's branch that holds work the remote lacks"
    );
}

#[test]
fn a_run_says_how_it_ended_where_its_output_is_and_how_long_it_took() {
    let harness = Harness::new();
    let claim = harness.claim("build");
    harness.check_does("build", |spec| {
        std::fs::write(&spec.output, "error: no such crate\n").unwrap();
        vec![Observed::Running { pid: 7 }, exited(2)]
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let ran: Ran = cx.run(&workspace, run_of("build")).unwrap();
    assert_eq!(ran.how, HowItRan::Exited { code: 2 });
    assert!(!ran.succeeded());
    assert_eq!(ran.output_tail().unwrap(), "error: no such crate\n");
    assert!(ran.ms > 0, "{ran:?}");
}

#[test]
fn a_run_past_its_limit_is_stopped_and_timed_out() {
    let harness = Harness::new();
    let claim = harness.claim("build");
    harness.check_ends("build", vec![Observed::Running { pid: 7 }]);
    harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let ran = cx.run(&workspace, run_of("build")).unwrap();
    assert_eq!(
        ran.how,
        HowItRan::TimedOut {
            limit: SignedDuration::from_mins(5)
        }
    );
    assert_eq!(harness.os.stops().len(), 1);
}

#[test]
fn a_replayed_run_returns_its_recorded_result_without_running_again() {
    let harness = Harness::new();
    let claim = harness.claim("build");
    writes_built(&harness);
    let mut store = harness.store();
    let first = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        cx.run(&workspace, run_of("build")).unwrap()
    };
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let again = cx.run(&workspace, run_of("build")).unwrap();
    assert_eq!(again, first);
    assert_eq!(starts_of(&harness, "build").len(), 1);
    assert!(workspace.path.join(BUILT).exists());
    assert_eq!(
        std::fs::read_to_string(workspace.path.join(GREETING)).unwrap(),
        "hello"
    );
}
