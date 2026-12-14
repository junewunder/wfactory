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
use machines::unit::State;
use support::{
    GREETING, Harness, PanicAt, SessionPlan, ask, exited, greeting_checks, landing_checks,
    outcome_of, outcome_of_land, quiet_crashes,
};
use tracker::{Tracker, Unit, UnitId};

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
    unit: &Unit,
) -> Result<Result<(lane::Workspace, lane::Checked), Outcome>, Stop> {
    let workspace = cx.workspace()?;
    let gathered = cx.gather(&workspace, "inputs.md", |workspace| {
        GATHERS.with(|count| count.set(count.get() + 1));
        std::fs::read_to_string(workspace.path.join(GREETING))
            .map(|greeting| format!("the greeting read: {greeting}\n"))
    })?;
    let mut asked = ask(&unit.body);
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

fn gather_fix_and_check(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match gather_fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => Ok(outcome_of_land(cx.land(&workspace, checked, &[])?)),
        Err(outcome) => Ok(outcome),
    }
}

fn gather_fix_and_hand_off(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match gather_fix_and_gate(cx, unit)? {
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
            "unit",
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
        &Programs::new().with("unit", program),
        Mode::UntilEmpty,
    )?
    .len();
    if lands == Lands::InTheLane {
        return Ok(worked);
    }
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    let landed = lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        Mode::UntilEmpty,
    )?
    .len();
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
                "SELECT count(*) FROM transition WHERE machine = 'unit' AND event = 'land'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if lands != 1 {
            return Err(format!("the unit landed {lands} times"));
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
    let unit = Tracker::new(&mut harness.store())
        .show(UnitId(1))
        .unwrap()
        .0;
    if (unit.state, unit.attempt) != (State::Done, 1) {
        return Err(format!(
            "the unit is {} at attempt {}",
            unit.state, unit.attempt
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
        return Err(format!("refs of the finished unit are left: {left}"));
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
fn a_crash_at_every_clock_read_of_a_hand_off_and_its_lander_lands_the_unit_once() {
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

fn build_and_finish(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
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
            "unit",
            lane::Clock::now(&*harness.clock),
        )
        .unwrap();
    harness.check_does("build", |spec| {
        std::fs::write(spec.dir.join(BUILT), "built\n").unwrap();
        vec![
            os::Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(0),
        ]
    });
    harness
}

fn work_sessionless(harness: &Harness, clock: &dyn lane::Clock) -> Result<usize, lane::Error> {
    let mut store = harness.store();
    Ok(lane::work(
        &mut harness.setup_on(&mut store, &harness.worker, clock),
        &Programs::new().with("unit", build_and_finish),
        Mode::UntilEmpty,
    )?
    .len())
}

fn sessionless_laws(harness: &Harness, remote_before: &World) -> Result<(), String> {
    let builds = support::starts_of(harness, "build").len();
    if builds != 1 {
        return Err(format!("the build ran {builds} times"));
    }
    let unit = Tracker::new(&mut harness.store())
        .show(UnitId(1))
        .unwrap()
        .0;
    if (unit.state, unit.attempt) != (State::Done, 1) {
        return Err(format!(
            "the unit is {} at attempt {}",
            unit.state, unit.attempt
        ));
    }
    let found = remote(harness);
    if found.commits != remote_before.commits || found.tree != remote_before.tree {
        return Err(String::from("something landed on the remote"));
    }
    let built = support::git(
        &harness.root,
        &["show", &format!("{}:{BUILT}", harness.branch(1))],
    );
    if built != "built" {
        return Err(format!("the unit's branch holds {built:?}, not the build"));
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
fn a_crash_at_every_clock_read_of_a_sessionless_unit_runs_its_command_once_and_keeps_its_work() {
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

fn build_wait_and_finish(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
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
    let woke = cx.wait_on(lane::Wait::on([tracker::On::Unit(UnitId(2))]))?;
    Ok(Outcome::Finished {
        note: format!(
            "build {}, then unit 2 {}",
            ran.how,
            woke.of(&tracker::On::Unit(UnitId(2))).unwrap()
        ),
    })
}

fn waiting_world() -> Harness {
    let harness = Harness::new();
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    let now = lane::Clock::now(&*harness.clock);
    tracker
        .add("build and use the copies", "", "waits", now)
        .unwrap();
    tracker.add("fold the copies", "", "unit", now).unwrap();
    harness.check_does("build", |spec| {
        std::fs::write(spec.dir.join(BUILT), "built\n").unwrap();
        vec![
            os::Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(0),
        ]
    });
    harness
}

fn work_waiting(harness: &Harness, clock: &dyn lane::Clock) -> Result<usize, lane::Error> {
    let mut store = harness.store();
    Ok(lane::work(
        &mut harness.setup_on(&mut store, &harness.worker, clock),
        &Programs::new()
            .with("waits", build_wait_and_finish)
            .with("unit", build_and_finish),
        Mode::UntilEmpty,
    )?
    .len())
}

fn unit_events(harness: &Harness) -> Vec<(i64, String)> {
    harness
        .sql()
        .prepare("SELECT subject, event FROM transition WHERE machine = 'unit' ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn waiting_laws(harness: &Harness, expected: &[(i64, String)]) -> Result<(), String> {
    let starts = harness.os.starts();
    let names: BTreeSet<_> = starts.iter().map(|spec| spec.name.clone()).collect();
    if names.len() != starts.len() {
        return Err(format!("a job was started twice: {names:?}"));
    }
    let builds = support::starts_of(harness, "build").len();
    if builds != 2 {
        return Err(format!("the builds ran {builds} times, not once per unit"));
    }
    for id in [1, 2] {
        let unit = Tracker::new(&mut harness.store())
            .show(UnitId(id))
            .unwrap()
            .0;
        if (unit.state, unit.attempt) != (State::Done, 1) {
            return Err(format!(
                "unit {id} is {} at attempt {}",
                unit.state, unit.attempt
            ));
        }
    }
    let found = unit_events(harness);
    if found != expected {
        return Err(format!("the transitions are {found:?}, not {expected:?}"));
    }
    let note: String = harness
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'unit' AND subject = 1 AND event = 'finish'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    if note != "finished: build exit 0, then unit 2 done: finished: build exit 0" {
        return Err(format!("unit 1 finished with {note:?}"));
    }
    let effects = support::effects(harness);
    if effects
        .iter()
        .any(|(attempt, .., finished)| *attempt != 1 || !finished)
    {
        return Err(format!("the journal is {effects:?}"));
    }
    Ok(())
}

fn window(harness: &Harness, logs: &support::Capture) -> &'static str {
    let events = unit_events(harness);
    let has = |id: i64, event: &str| events.iter().any(|(s, e)| *s == id && e == event);
    let wait_in_flight: bool = harness
        .sql()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM effect WHERE unit = 1 AND kind = 'wait' AND result IS NULL)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let all = logs.0.lock().unwrap();
    let last = all
        .last()
        .map(|(name, fields)| (name.as_str(), fields.get("kind")));
    if has(1, "resume") {
        match last {
            Some(("lane.resumed", _)) => "after the resume, before the program runs",
            Some(("step.started", Some(kind))) if kind == "wait" && wait_in_flight => {
                "after the replay, before the wait's result is written"
            }
            _ => "after the resume",
        }
    } else if has(1, "suspend") {
        if has(2, "claim") {
            "while the other unit runs"
        } else {
            "after the suspend, before the next claim"
        }
    } else if wait_in_flight {
        "inside the wait, before the suspend"
    } else {
        "before the wait"
    }
}

#[test]
fn a_crash_at_every_clock_read_of_a_program_that_waits_ends_as_a_run_with_no_crash() {
    quiet_crashes();
    let baseline = waiting_world();
    let counting = panic_at(&baseline, None);
    assert_eq!(work_waiting(&baseline, &counting).unwrap(), 3);
    let expected = unit_events(&baseline);
    let events: Vec<&str> = expected.iter().map(|(_, e)| e.as_str()).collect();
    assert_eq!(
        events,
        ["claim", "suspend", "claim", "finish", "resume", "finish"]
    );
    waiting_laws(&baseline, &expected).unwrap();
    let n = counting.calls.load(Ordering::SeqCst);
    let mut crashed_in = BTreeSet::new();
    let mut failures = Vec::new();
    for k in 0..n {
        let harness = waiting_world();
        let crashing = panic_at(&harness, Some(k));
        let (crashed, logs) = support::captured(|| {
            catch_unwind(AssertUnwindSafe(|| work_waiting(&harness, &crashing)))
        });
        assert!(crashed.is_err(), "clock read {k} of {n} did not crash");
        let at = window(&harness, &logs);
        crashed_in.insert(at);
        let checked = match work_waiting(&harness, &*harness.clock) {
            Ok(_) => waiting_laws(&harness, &expected),
            Err(error) => Err(format!("the resumed run failed: {error}")),
        };
        if let Err(why) = checked {
            failures.push(format!("crash at clock read {k} of {n}, {at}: {why}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    for at in [
        "inside the wait, before the suspend",
        "after the suspend, before the next claim",
        "after the resume, before the program runs",
        "after the replay, before the wait's result is written",
    ] {
        assert!(crashed_in.contains(at), "no crash {at}: {crashed_in:?}");
    }
    println!("waiting crash sweep: {n} clock reads: {crashed_in:?}");
}

fn file_two_and_wait(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let mut filed = Vec::new();
    for part in ["left", "right"] {
        let id = cx.add_unit(
            part,
            &tracker::NewUnit {
                title: &format!("build the {part} half"),
                kind: "unit",
                ..tracker::NewUnit::default()
            },
        )?;
        filed.push(tracker::On::Unit(id));
    }
    let ended = cx.wait_for_all(filed)?;
    Ok(Outcome::Finished {
        note: ended
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; "),
    })
}

fn family_world() -> Harness {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add(
            "build both halves",
            "",
            "files",
            lane::Clock::now(&*harness.clock),
        )
        .unwrap();
    harness.check_does("build", |spec| {
        std::fs::write(spec.dir.join(BUILT), "built\n").unwrap();
        vec![
            os::Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(0),
        ]
    });
    harness
}

fn work_family(harness: &Harness, clock: &dyn lane::Clock) -> Result<usize, lane::Error> {
    let mut store = harness.store();
    Ok(lane::work(
        &mut harness.setup_on(&mut store, &harness.worker, clock),
        &Programs::new()
            .with("files", file_two_and_wait)
            .with("unit", build_and_finish),
        Mode::UntilEmpty,
    )?
    .len())
}

fn family_laws(harness: &Harness, expected_note: &str) -> Result<(), String> {
    let units: Vec<(i64, String, String)> = harness
        .sql()
        .prepare("SELECT id, title, state FROM unit ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let expected = vec![
        (1, String::from("build both halves"), String::from("done")),
        (2, String::from("build the left half"), String::from("done")),
        (
            3,
            String::from("build the right half"),
            String::from("done"),
        ),
    ];
    if units != expected {
        return Err(format!("the units are {units:?}, not {expected:?}"));
    }
    let children: Vec<(i64, i64, String)> = harness
        .sql()
        .prepare("SELECT parent, unit, key FROM child ORDER BY effect")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    if children != [(1, 2, String::from("left")), (1, 3, String::from("right"))] {
        return Err(format!("which unit filed which reads {children:?}"));
    }
    let builds = support::starts_of(harness, "build").len();
    if builds != 2 {
        return Err(format!("the builds ran {builds} times, not once per child"));
    }
    let note: String = harness
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'unit' AND subject = 1 AND event = 'finish'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    if note != expected_note {
        return Err(format!("unit 1 finished with {note:?}"));
    }
    Ok(())
}

fn family_window(harness: &Harness, logs: &support::Capture) -> &'static str {
    let filed: i64 = harness
        .sql()
        .query_row(
            "SELECT count(*) FROM effect WHERE unit = 1 AND kind = 'add_unit' AND result IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    match window(harness, logs) {
        "before the wait" => match filed {
            0 => "before the first add_unit",
            1 => "after the first add_unit, before the second",
            _ => "after the second add_unit, before the wait",
        },
        other => other,
    }
}

#[test]
fn a_crash_at_every_clock_read_of_a_program_that_files_two_children_and_waits_ends_with_two_children()
 {
    quiet_crashes();
    let baseline = family_world();
    let counting = panic_at(&baseline, None);
    assert_eq!(work_family(&baseline, &counting).unwrap(), 5);
    let note: String = baseline
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'unit' AND subject = 1 AND event = 'finish'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    family_laws(&baseline, &note).unwrap();
    let n = counting.calls.load(Ordering::SeqCst);
    let mut crashed_in = BTreeSet::new();
    let mut failures = Vec::new();
    for k in 0..n {
        let harness = family_world();
        let crashing = panic_at(&harness, Some(k));
        let (crashed, logs) = support::captured(|| {
            catch_unwind(AssertUnwindSafe(|| work_family(&harness, &crashing)))
        });
        assert!(crashed.is_err(), "clock read {k} of {n} did not crash");
        let at = family_window(&harness, &logs);
        crashed_in.insert(at);
        let checked = match work_family(&harness, &*harness.clock) {
            Ok(_) => family_laws(&harness, &note),
            Err(error) => Err(format!("the resumed run failed: {error}")),
        };
        if let Err(why) = checked {
            failures.push(format!("crash at clock read {k} of {n}, {at}: {why}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    for at in [
        "before the first add_unit",
        "after the first add_unit, before the second",
        "after the second add_unit, before the wait",
        "inside the wait, before the suspend",
        "after the suspend, before the next claim",
        "after the resume, before the program runs",
        "after the replay, before the wait's result is written",
    ] {
        assert!(crashed_in.contains(at), "no crash {at}: {crashed_in:?}");
    }
    println!("family crash sweep: {n} clock reads: {crashed_in:?}");
}

fn start_wait_and_finish(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let started = cx.start(
        &workspace,
        lane::Run {
            name: String::from("score"),
            command: vec![String::from("score")],
            time_limit: jiff::SignedDuration::from_mins(30),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        },
    )?;
    let woke = cx.wait_on(lane::Wait::on([started.on()]))?;
    Ok(Outcome::Finished {
        note: format!("score {}", started.ran(&woke).unwrap().how),
    })
}

fn starting_world() -> Harness {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add(
            "score the build",
            "",
            "starts",
            lane::Clock::now(&*harness.clock),
        )
        .unwrap();
    harness.check_ends(
        "score",
        vec![
            os::Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            os::Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            os::Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(0),
        ],
    );
    harness
}

fn work_starting(harness: &Harness, clock: &dyn lane::Clock) -> Result<usize, lane::Error> {
    let mut store = harness.store();
    Ok(lane::work(
        &mut harness.setup_on(&mut store, &harness.worker, clock),
        &Programs::new().with("starts", start_wait_and_finish),
        Mode::UntilEmpty,
    )?
    .len())
}

fn starting_laws(harness: &Harness, expected: &str) -> Result<(), String> {
    let starts = support::starts_of(harness, "score").len();
    if starts != 1 {
        return Err(format!("the score was started {starts} times"));
    }
    let jobs: Vec<String> = harness
        .sql()
        .prepare("SELECT state FROM job")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    if jobs != ["exited"] {
        return Err(format!("the job rows are {jobs:?}"));
    }
    let unit = Tracker::new(&mut harness.store())
        .show(UnitId(1))
        .unwrap()
        .0;
    if (unit.state, unit.attempt) != (State::Done, 1) {
        return Err(format!(
            "the unit is {} at attempt {}",
            unit.state, unit.attempt
        ));
    }
    let note: String = harness
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'unit' AND event = 'finish'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    if note != expected {
        return Err(format!("the unit finished with {note:?}, not {expected:?}"));
    }
    let effects = support::effects(harness);
    if effects
        .iter()
        .any(|(attempt, .., finished)| *attempt != 1 || !finished)
    {
        return Err(format!("the journal is {effects:?}"));
    }
    Ok(())
}

fn start_window(harness: &Harness) -> &'static str {
    let start: Option<bool> = harness
        .sql()
        .query_row(
            "SELECT result IS NOT NULL FROM effect WHERE kind = 'start'",
            [],
            |row| row.get(0),
        )
        .ok();
    let launched = !support::starts_of(harness, "score").is_empty();
    let suspended = unit_events(harness)
        .iter()
        .any(|(_, event)| event == "suspend");
    match (start, launched, suspended) {
        (None, ..) => "before the start",
        (Some(false), false, _) => "after the start's row, before its job is launched",
        (Some(false), true, _) => "after the launch, before the start's result is written",
        (Some(true), _, false) => "after the start, before the suspend",
        (Some(true), _, true) => "after the suspend",
    }
}

#[test]
fn a_crash_at_every_clock_read_of_a_program_that_starts_a_job_and_waits_starts_it_once() {
    quiet_crashes();
    let baseline = starting_world();
    let counting = panic_at(&baseline, None);
    work_starting(&baseline, &counting).unwrap();
    let events: Vec<String> = unit_events(&baseline)
        .into_iter()
        .map(|(_, event)| event)
        .collect();
    assert_eq!(events, ["claim", "suspend", "resume", "finish"]);
    let expected = "finished: score exit 0";
    starting_laws(&baseline, expected).unwrap();
    let n = counting.calls.load(Ordering::SeqCst);
    let mut crashed_in = BTreeSet::new();
    let mut failures = Vec::new();
    for k in 0..n {
        let harness = starting_world();
        let crashing = panic_at(&harness, Some(k));
        let crashed = catch_unwind(AssertUnwindSafe(|| work_starting(&harness, &crashing)));
        assert!(crashed.is_err(), "clock read {k} of {n} did not crash");
        let at = start_window(&harness);
        crashed_in.insert(at);
        let checked = match work_starting(&harness, &*harness.clock) {
            Ok(_) => starting_laws(&harness, expected),
            Err(error) => Err(format!("the resumed run failed: {error}")),
        };
        if let Err(why) = checked {
            failures.push(format!("crash at clock read {k} of {n}, {at}: {why}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    for at in [
        "after the start's row, before its job is launched",
        "after the launch, before the start's result is written",
        "after the start, before the suspend",
    ] {
        assert!(crashed_in.contains(at), "no crash {at}: {crashed_in:?}");
    }
    println!("starting crash sweep: {n} clock reads: {crashed_in:?}");
}
