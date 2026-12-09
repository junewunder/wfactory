#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::cell::Cell;
use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};

use jiff::SignedDuration;
use lane::{
    Ask, Check, Cx, Mode, Outcome, Programs, ReviewAsk, Reviewed, Said, Stop, Submitted, Verdict,
};
use machines::Machine;
use machines::task::State;
use support::{
    GREETING, Harness, PanicAt, SessionPlan, ask, exited, greeting_checks, landing_checks,
    outcome_of, outcome_of_land, quiet_crashes,
};
use tracker::{Task, TaskId, Tracker};

const SEEN: &str = "seen.txt";
const GATHERED: &str = "the greeting read: hello\n";

thread_local! {
    static GATHERS: Cell<u32> = const { Cell::new(0) };
}

fn gathers() -> u32 {
    GATHERS.with(Cell::get)
}

fn gather_fix_and_gate(
    cx: &mut Cx<'_>,
    task: &Task,
) -> Result<Result<(lane::Workspace, lane::Checked), Outcome>, Stop> {
    let workspace = cx.workspace()?;
    let gathered = cx.gather(&workspace, "inputs.md", |workspace| {
        GATHERS.with(|count| count.set(count.get() + 1));
        std::fs::read_to_string(workspace.path.join(GREETING))
            .map(|greeting| format!("the greeting read: {greeting}\n"))
    })?;
    let mut asked = ask(&task.body);
    asked.read_first = vec![gathered];
    let mut said = cx.session(&workspace, &asked)?;
    let candidate = loop {
        let (candidate, session) = match outcome_of(said) {
            Ok(outcome) => return Ok(Err(outcome)),
            Err(Said::Done {
                candidate, session, ..
            }) => (candidate, session),
            Err(other) => unreachable!("{other:?}"),
        };
        let review = ReviewAsk {
            prompt: String::from("Review the greeting."),
            read_first: Vec::new(),
            time_limit: SignedDuration::from_mins(10),
            worker: None,
        };
        match cx.review(&workspace, &candidate, &review)? {
            Reviewed::Pass { .. } => break candidate,
            Reviewed::Fix { findings } => {
                let fix = Ask {
                    continues: Some(session),
                    ..ask(&findings)
                };
                said = cx.session(&workspace, &fix)?;
            }
            Reviewed::NoVerdict { why } => return Ok(Err(Outcome::HandedBack { why })),
        }
    };
    let mut gate = vec![Check::may_change([GREETING, SEEN]).unwrap()];
    gate.extend(greeting_checks());
    Ok(match cx.check(&workspace, &candidate, &gate)? {
        Verdict::Pass(checked) => Ok((workspace, checked)),
        Verdict::Fail(findings) => Err(Outcome::HandedBack {
            why: findings.output_tail,
        }),
        Verdict::NoVerdict { why, .. } => Err(Outcome::Cant { why }),
    })
}

fn gather_fix_and_check(cx: &mut Cx<'_>, task: &Task) -> Result<Outcome, Stop> {
    match gather_fix_and_gate(cx, task)? {
        Ok((workspace, checked)) => Ok(outcome_of_land(cx.land(&workspace, checked, &[])?)),
        Err(outcome) => Ok(outcome),
    }
}

fn gather_fix_and_hand_off(cx: &mut Cx<'_>, task: &Task) -> Result<Outcome, Stop> {
    match gather_fix_and_gate(cx, task)? {
        Ok((workspace, checked)) => Ok(Outcome::HandedOff(cx.hand_off(
            &workspace,
            checked,
            &landing_checks(),
        )?)),
        Err(outcome) => Ok(outcome),
    }
}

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
    harness.plan(SessionPlan {
        copies: vec![(String::from(".wf-gathered/inputs.md"), String::from(SEEN))],
        ..SessionPlan::done("hello, there")
    });
    harness.plan(SessionPlan::says(
        Submitted::Fix,
        "the greeting must say hello, world",
    ));
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the greeting is right"));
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
        Lands::InTheLane => gather_fix_and_check,
        Lands::ByTheLander => gather_fix_and_hand_off,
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
    let seen = support::remote_file(harness, SEEN);
    if format!("{seen}\n") != GATHERED {
        return Err(format!("the session saw {seen:?}, not what was gathered"));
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
        let gathered_before = gathers();
        let crashed = catch_unwind(AssertUnwindSafe(|| work(&harness, &crashing, lands)));
        assert!(crashed.is_err(), "clock read {k} of {n} did not crash");
        let step = interrupted(&harness);
        crashed_in.insert(step.clone());
        let checked = match work(&harness, &*harness.clock, lands) {
            Ok(_) => laws(&harness, &expected, lands).and_then(|()| {
                let gathered = gathers() - gathered_before;
                let allowed = if step == "gather" { 2 } else { 1 };
                if gathered > allowed {
                    Err(format!("gathered {gathered} times, at most {allowed}"))
                } else {
                    Ok(())
                }
            }),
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
        &[
            "workspace",
            "gather",
            "session",
            "review",
            "check",
            "rebase",
            "push",
        ],
    );
}

#[test]
fn a_crash_at_every_clock_read_of_a_hand_off_and_its_lander_lands_the_task_once() {
    sweep(
        Lands::ByTheLander,
        &[
            "workspace",
            "gather",
            "session",
            "review",
            "check",
            "landing_workspace",
            "rebase",
            "push",
        ],
    );
}

const BUILT: &str = "built.txt";

fn build_and_finish(cx: &mut Cx<'_>, _task: &Task) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ran = cx.run(
        &workspace,
        lane::Run {
            name: String::from("build"),
            command: vec![String::from("build")],
            time_limit: jiff::SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        },
    )?;
    Ok(Outcome::Finished {
        note: format!("build {}", ran.how),
    })
}

fn sessionless_world() -> Harness {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add(
            "build the site",
            "",
            "task",
            lane::Clock::now(&*harness.clock),
        )
        .unwrap();
    harness.check_does("build", |spec| {
        std::fs::write(spec.dir.join(BUILT), "built\n").unwrap();
        vec![os::Observed::Running { pid: 7 }, exited(0)]
    });
    harness
}

fn work_sessionless(harness: &Harness, clock: &dyn lane::Clock) -> Result<usize, lane::Error> {
    let mut store = harness.store();
    Ok(lane::work(
        &mut harness.setup_on(&mut store, &harness.worker, clock),
        &Programs::new().with("task", build_and_finish),
        Mode::UntilEmpty,
    )?
    .len())
}

fn sessionless_laws(harness: &Harness, remote_before: &World) -> Result<(), String> {
    let builds = support::starts_of(harness, "build").len();
    if builds != 1 {
        return Err(format!("the build ran {builds} times"));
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
    if found.commits != remote_before.commits || found.tree != remote_before.tree {
        return Err(String::from("something landed on the remote"));
    }
    let built = support::git(&harness.root, &["show", &format!("wf/task-1:{BUILT}")]);
    if built != "built" {
        return Err(format!("the task's branch holds {built:?}, not the build"));
    }
    let effects = support::effects(harness);
    let kinds: Vec<&str> = effects
        .iter()
        .map(|(_, _, kind, _)| kind.as_str())
        .collect();
    if kinds != ["workspace", "run"] || effects.iter().any(|(.., finished)| !finished) {
        return Err(format!("the journal is {effects:?}"));
    }
    Ok(())
}

#[test]
fn a_crash_at_every_clock_read_of_a_sessionless_task_runs_its_command_once_and_keeps_its_work() {
    quiet_crashes();
    let baseline = sessionless_world();
    let before = remote(&baseline);
    let counting = panic_at(&baseline, None);
    assert_eq!(work_sessionless(&baseline, &counting).unwrap(), 1);
    sessionless_laws(&baseline, &before).unwrap();
    let n = counting.calls.load(Ordering::SeqCst);
    let mut crashed_in = BTreeSet::new();
    let mut failures = Vec::new();
    for k in 0..n {
        let harness = sessionless_world();
        let crashing = panic_at(&harness, Some(k));
        let crashed = catch_unwind(AssertUnwindSafe(|| work_sessionless(&harness, &crashing)));
        assert!(crashed.is_err(), "clock read {k} of {n} did not crash");
        let step = interrupted(&harness);
        crashed_in.insert(step.clone());
        let checked = match work_sessionless(&harness, &*harness.clock) {
            Ok(_) => sessionless_laws(&harness, &before),
            Err(error) => Err(format!("the resumed run failed: {error}")),
        };
        if let Err(why) = checked {
            failures.push(format!("crash at clock read {k} of {n}, in {step}: {why}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    for kind in ["workspace", "run", "after run"] {
        assert!(
            crashed_in.contains(kind),
            "no crash inside {kind}: {crashed_in:?}"
        );
    }
    println!("sessionless crash sweep: {n} clock reads: {crashed_in:?}");
}
