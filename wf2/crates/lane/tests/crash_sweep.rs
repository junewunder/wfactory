#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};

use lane::{Mode, Programs};
use machines::Machine;
use machines::task::State;
use support::{
    GREETING, Harness, PanicAt, SessionPlan, exited, fix_within_greeting_and_check,
    fix_within_greeting_and_hand_off, quiet_crashes,
};
use tracker::{TaskId, Tracker};

fn world() -> Harness {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "task",
            lane::Clock::now(&*harness.clock),
        )
        .unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    harness.check_ends("suite", vec![exited(0)]);
    harness
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lands {
    InTheLane,
    ByTheLander,
}

fn work(harness: &Harness, clock: &dyn lane::Clock, lands: Lands) -> Result<usize, lane::Error> {
    let program = match lands {
        Lands::InTheLane => fix_within_greeting_and_check,
        Lands::ByTheLander => fix_within_greeting_and_hand_off,
    };
    let mut store = harness.store();
    let worked = lane::work(
        &mut harness.setup_on(&mut store, &harness.worker, clock),
        &Programs::new().with("task", program),
        Mode::UntilEmpty,
    )?
    .len();
    if lands == Lands::InTheLane {
        return Ok(worked);
    }
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    let landed = lane::land_queue(&mut setup, lane::serial, Mode::UntilEmpty)?.len();
    Ok(worked + landed)
}

fn panic_at(harness: &Harness, at: Option<u32>) -> PanicAt {
    PanicAt {
        inner: harness.clock.clone(),
        calls: AtomicU32::new(0),
        at,
    }
}

fn interrupted(harness: &Harness) -> String {
    let rows: Vec<(String, bool)> = harness
        .sql()
        .prepare("SELECT kind, result IS NOT NULL FROM effect ORDER BY seq")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    match rows.iter().find(|(_, finished)| !finished) {
        Some((kind, _)) => kind.clone(),
        None => match rows.last() {
            Some((kind, _)) => format!("after {kind}"),
            None => String::from("before any step"),
        },
    }
}

struct World {
    tree: String,
    commits: String,
}

fn remote(harness: &Harness) -> World {
    World {
        tree: support::git(&harness.origin, &["rev-parse", "main^{tree}"]),
        commits: support::git(&harness.origin, &["rev-list", "--count", "main"]),
    }
}

fn laws(harness: &Harness, expected: &World, lands: Lands) -> Result<(), String> {
    if lands == Lands::ByTheLander {
        let rows: Vec<(Option<String>, Option<String>)> = harness
            .sql()
            .prepare("SELECT landed, refusal FROM candidate ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let tip = support::remote_head(harness);
        if rows != [(Some(tip.clone()), None)] {
            return Err(format!(
                "the candidates are {rows:?}, not one landed at {tip}"
            ));
        }
        let lands: i64 = harness
            .sql()
            .query_row(
                "SELECT count(*) FROM transition WHERE machine = 'task' AND event = 'land'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if lands != 1 {
            return Err(format!("the task landed {lands} times"));
        }
    }
    let starts = harness.os.starts();
    let names: BTreeSet<_> = starts.iter().map(|spec| spec.name.clone()).collect();
    if names.len() != starts.len() {
        return Err(format!("a job was started twice: {names:?}"));
    }
    let jobs: Vec<(String, String)> = harness
        .sql()
        .prepare("SELECT tag, state FROM job ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (tag, state) in &jobs {
        let state: machines::job::State = state.parse().unwrap();
        if !state.is_final() {
            return Err(format!("job {tag} is left {state}"));
        }
    }
    if starts.len() != jobs.len() {
        return Err(format!(
            "{} starts for {} job rows",
            starts.len(),
            jobs.len()
        ));
    }
    let task = Tracker::new(&mut harness.store())
        .show(TaskId(1))
        .unwrap()
        .0;
    if (task.state, task.attempt) != (State::Done, 1) {
        return Err(format!(
            "the task is {} at attempt {}",
            task.state, task.attempt
        ));
    }
    let found = remote(harness);
    if found.commits != expected.commits || found.tree != expected.tree {
        return Err(format!(
            "the remote has {} commits with tree {}, the uninterrupted run left {} with {}",
            found.commits, found.tree, expected.commits, expected.tree
        ));
    }
    let left = support::git(
        &harness.root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/wf/",
            "refs/heads/wf/",
        ],
    );
    if !left.is_empty() {
        return Err(format!("refs of the finished task are left: {left}"));
    }
    let greeting = support::remote_file(harness, GREETING);
    if greeting != "hello, world" {
        return Err(format!("the remote greeting is {greeting:?}"));
    }
    let effects = support::effects(harness);
    for (n, (attempt, seq, kind, finished)) in effects.iter().enumerate() {
        if *attempt != 1 || *seq != i64::try_from(n).unwrap() || !finished {
            return Err(format!(
                "effect {n} is {kind} at attempt {attempt} seq {seq}, finished {finished}"
            ));
        }
    }
    Ok(())
}

fn sweep(lands: Lands, inside: &[&str]) {
    quiet_crashes();
    let baseline = world();
    let counting = panic_at(&baseline, None);
    let settled = work(&baseline, &counting, lands).unwrap();
    assert_eq!(settled, if lands == Lands::InTheLane { 1 } else { 2 });
    let expected = remote(&baseline);
    laws(&baseline, &expected, lands).unwrap();
    let n = counting.calls.load(Ordering::SeqCst);
    assert!(n > 20, "only {n} clock reads");
    let mut crashed_in = BTreeSet::new();
    let mut failures = Vec::new();
    for k in 0..n {
        let harness = world();
        let crashing = panic_at(&harness, Some(k));
        let crashed = catch_unwind(AssertUnwindSafe(|| work(&harness, &crashing, lands)));
        assert!(crashed.is_err(), "clock read {k} of {n} did not crash");
        let step = interrupted(&harness);
        crashed_in.insert(step.clone());
        let checked = match work(&harness, &*harness.clock, lands) {
            Ok(_) => laws(&harness, &expected, lands),
            Err(error) => Err(format!("the resumed run failed: {error}")),
        };
        if let Err(why) = checked {
            failures.push(format!("crash at clock read {k} of {n}, in {step}: {why}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    for kind in inside {
        assert!(
            crashed_in.contains(*kind),
            "no crash inside {kind}: {crashed_in:?}"
        );
    }
    println!("crash sweep: {n} clock reads, every one crashed: {crashed_in:?}");
}

#[test]
fn a_crash_at_every_clock_read_resumes_to_the_same_landing() {
    sweep(
        Lands::InTheLane,
        &["workspace", "session", "check", "rebase", "push"],
    );
}

#[test]
fn a_crash_at_every_clock_read_of_a_hand_off_and_its_lander_lands_the_task_once() {
    sweep(
        Lands::ByTheLander,
        &[
            "workspace",
            "session",
            "check",
            "landing_workspace",
            "rebase",
            "push",
        ],
    );
}
