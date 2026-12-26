#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Clock, Cx, HowItRan, Mode, Outcome, Programs, Ran, Run, Settle, Stop};
use machines::unit::State;
use os::Observed;
use support::{GREETING, Harness, effects, exited, starts_of};
use tracker::{Tracker, Unit, UnitId};

const BUILT: &str = "built.txt";

fn run_of(command: &str) -> Run {
    Run {
        name: command.to_owned(),
        command: vec![command.to_owned()],
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn build_and_finish(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ran = cx.run(&workspace, run_of("build"))?;
    Ok(Outcome::finished(format!("build {}", ran.how)))
}

fn publish_and_finish(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ran = cx.run(&workspace, run_of("publish"))?;
    if !ran.succeeded() {
        return Ok(Outcome::Cant {
            why: format!("publish {}", ran.how),
        });
    }
    Ok(Outcome::finished("published"))
}

fn add(harness: &Harness, title: &str) {
    Tracker::new(&mut harness.store())
        .add(title, "", "unit", lane::Clock::now(&*harness.clock))
        .unwrap();
}

fn work(harness: &Harness, program: lane::Program) -> Vec<lane::Settled> {
    let mut store = harness.store();
    lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &Programs::new().with("unit", program),
        Mode::UntilEmpty,
    )
    .unwrap()
}

fn unit(harness: &Harness) -> Unit {
    Tracker::new(&mut harness.store())
        .show(UnitId(1))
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
            note: String::from("finished: published"),
            value: None,
        }
    );
    assert_eq!(settled[0].outcome_name(), "finished");
    assert_eq!(unit(&harness).state, State::Done);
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
    assert_eq!(started[0].env["WF_UNIT"], "1");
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
        "a finished unit that left nothing keeps no refs: {left}"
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
            note: String::from("finished: build exit 0"),
            value: None,
        }
    );
    assert_eq!(unit(&harness).state, State::Done);
    assert_eq!(support::remote_head(&harness), remote_before);
    assert_eq!(
        support::git(&harness.origin, &["branch", "--list", "wf/*"]),
        "",
        "nothing is pushed to the remote"
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:{BUILT}", harness.branch(1))]
        ),
        "built"
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["log", "-1", "--format=%s%n%n%b", &harness.branch(1)]
        ),
        "unit 1: build the site\n\nWork left by attempt 1, whose program ended (finished: build exit 0)."
    );
    let mut store = harness.store();
    lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:{BUILT}", harness.branch(1))]
        ),
        "built",
        "tidy keeps a done unit's branch that holds work the remote lacks"
    );
}

#[test]
fn a_run_says_how_it_ended_where_its_output_is_and_how_long_it_took() {
    let harness = Harness::new();
    let claim = harness.claim("build");
    harness.check_does("build", |spec| {
        std::fs::write(&spec.output, "error: no such crate\n").unwrap();
        vec![
            Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(2),
        ]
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
fn an_error_before_a_redrawn_line_is_read_and_the_file_stays_whole() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("job.out");
    let mut printed = String::from("\x1b[31merror\x1b[0m: no such crate\n");
    for percent in 1..=1000 {
        printed.push_str(&format!("\rdownloading {percent}/1000"));
    }
    std::fs::write(&path, &printed).unwrap();
    let shown = "error: no such crate\ndownloading 1000/1000";
    assert_eq!(lane::output_tail(&path).unwrap(), shown);
    let said = lane::output_of_a_failure_with_each_line(&path, str::to_owned).unwrap();
    assert!(said.ends_with(&format!("{shown}\n")), "{said}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), printed);
}

#[test]
fn a_run_past_its_limit_is_stopped_and_timed_out() {
    let harness = Harness::new();
    let claim = harness.claim("build");
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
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
fn time_a_run_did_no_work_in_is_left_out_of_its_limit_and_the_limit_still_ends_it() {
    let harness = Harness::new();
    let claim = harness.claim("build");
    harness.check_ends(
        "build",
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let began = harness.clock.now();
    let waits_for = SignedDuration::from_mins(20);
    let ran = cx
        .run_leaving_out(&workspace, run_of("build"), &|launched, now| {
            now.duration_since(launched).min(waits_for)
        })
        .unwrap();
    let limit = SignedDuration::from_mins(5);
    assert_eq!(ran.how, HowItRan::TimedOut { limit });
    let took = harness.clock.now().duration_since(began);
    assert!(
        took > waits_for + limit && took < waits_for + limit + SignedDuration::from_mins(3),
        "{took:#}"
    );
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

fn build_then_cant(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    cx.run(&workspace, run_of("build"))?;
    Ok(Outcome::Cant {
        why: String::from("the upload server is down"),
    })
}

#[test]
fn work_a_run_left_is_kept_on_the_branch_whatever_way_the_program_ends() {
    let harness = Harness::new();
    add(&harness, "build the site");
    writes_built(&harness);
    let settled = work(&harness, build_then_cant);
    assert_eq!(settled[0].outcome_name(), "cant");
    assert_eq!(unit(&harness).state, State::Stuck);
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:{BUILT}", harness.branch(1))]
        ),
        "built"
    );
    assert_eq!(
        support::git(
            &harness.root,
            &["log", "-1", "--format=%b", &harness.branch(1)]
        ),
        "Work left by attempt 1, whose program ended (can't: the upload server is down)."
    );
}

#[test]
fn a_tree_whose_left_work_cannot_be_committed_is_kept_for_tidy_and_the_unit_released() {
    let harness = Harness::new();
    add(&harness, "build the site");
    writes_built(&harness);
    let hook = harness.root.join(".git/hooks/pre-commit");
    let seen = harness.state_dir.join("seen-by-the-hook");
    let notes = format!("printf %s \"$WF_ITS_OWN_GIT\" >'{}'", seen.display());
    os::write_program(&hook, format!("#!/bin/sh\n{notes}\nexit 1\n")).unwrap();
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        build_and_finish,
        &claim,
    );
    let Settle::Release { reason } = &settled.settle else {
        panic!("{settled:?}");
    };
    assert!(
        reason.starts_with(lane::LEFT_WORK_NOT_COMMITTED),
        "{reason}"
    );
    let told = std::fs::read_to_string(&seen).unwrap();
    assert_eq!(
        told, "1",
        "a git hook cannot tell wf's own commit from an agent's"
    );
    assert_eq!(unit(&harness).state, State::Queued);
    let tree = lane::work_tree(&harness.state_dir, UnitId(1), 1);
    assert_eq!(
        std::fs::read_to_string(tree.join(BUILT)).unwrap(),
        "built\n"
    );
    std::fs::remove_file(&hook).unwrap();
    lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    assert!(!tree.exists());
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:{BUILT}", harness.branch(1))]
        ),
        "built"
    );
}

fn heavy_build_and_finish(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ran = cx.run(
        &workspace,
        Run {
            slots: vec![String::from("heavy")],
            ..run_of("build")
        },
    )?;
    Ok(Outcome::finished(format!("build {}", ran.how)))
}

#[test]
fn a_command_that_takes_a_slot_starts_a_job_that_carries_it() {
    let harness = Harness::new();
    add(&harness, "build it");
    writes_built(&harness);
    work(&harness, heavy_build_and_finish);
    let builds: Vec<_> = harness
        .os
        .starts()
        .into_iter()
        .filter(|spec| spec.command == ["build"])
        .collect();
    assert_eq!(builds.len(), 1);
    assert_eq!(builds[0].slots, ["heavy"]);
}
