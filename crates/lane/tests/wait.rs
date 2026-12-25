#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use jiff::SignedDuration;
use jobs::{JobId, Jobs, Request};
use lane::{Clock, Cx, Mode, Outcome, Programs, Stop, Wait};
use machines::unit::State;
use os::{How, Observed};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use store::Store;
use support::{Harness, STORE_ID, TTL, captured, ended, exited, starts_of};
use tracker::{NewQuestion, NewUnit, On, QuestionRef, Resume, Tracker, UnitId};
use uuid::Uuid;

const LEFT: &str = "left.txt";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Plan {
    on: Vec<On>,
    #[serde(default)]
    stalled: bool,
    #[serde(default)]
    give_up_mins: Option<i64>,
    #[serde(default)]
    then_all: bool,
    #[serde(default)]
    build: bool,
}

fn build() -> lane::Run {
    lane::Run {
        name: String::from("build"),
        command: vec![String::from("build")],
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn waiter(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    let plan: Plan = unit.payload()?;
    let workspace = cx.workspace()?;
    if plan.build {
        cx.run(&workspace, build())?;
    }
    let left = workspace.path.join(LEFT);
    std::fs::write(&left, format!("left by attempt {}\n", cx.attempt())).map_err(|source| {
        Stop::Broken(lane::Error::Io {
            what: "write",
            path: left.clone(),
            source,
        })
    })?;
    let woke = cx.wait_on(Wait {
        on: plan.on.clone(),
        wake_on_stalled: plan.stalled,
        give_up_after: plan.give_up_mins.map(SignedDuration::from_mins),
    })?;
    let all = if plan.then_all {
        Some(cx.wait_for_all(plan.on.clone())?)
    } else {
        None
    };
    Ok(Outcome::Finished {
        note: json!({ "woke": woke, "all": all }).to_string(),
    })
}

fn finisher(_: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Finished {
        note: String::from("nothing to do"),
    })
}

fn sticker(_: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from("no api"),
    })
}

thread_local! {
    static RACER: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn swallows_and_lets_another_lane_in(
    cx: &mut Cx<'_>,
    unit: &tracker::Unit,
) -> Result<Outcome, Stop> {
    let plan: Plan = unit.payload()?;
    let workspace = cx.workspace()?;
    std::fs::write(workspace.path.join(LEFT), "left before the wait\n").unwrap();
    match cx.wait_on(Wait::on(plan.on)) {
        Ok(_) => Ok(Outcome::Finished {
            note: String::from("heard"),
        }),
        Err(stop) => {
            if let Some(db) = RACER.with(|racer| racer.borrow_mut().take()) {
                let mut store = Store::open(&db, Uuid::from_u128(STORE_ID)).unwrap();
                let now = cx_now();
                Tracker::new(&mut store)
                    .answer(
                        &QuestionRef::Name(String::from("colour")),
                        None,
                        "green",
                        now,
                    )
                    .unwrap();
                let resumed = Tracker::new(&mut store).resume("lane-2", TTL, now).unwrap();
                assert!(matches!(resumed, Resume::Resumed(_)), "{resumed:?}");
            }
            assert!(cx.workspace().is_err(), "no step runs after the suspend");
            Ok(Outcome::Cant {
                why: format!("swallowed: {stop}"),
            })
        }
    }
}

fn cx_now() -> jiff::Timestamp {
    support::start()
}

fn says_suspended(_: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    Err(Stop::Suspended {
        on: String::from("nothing"),
    })
}

fn programs() -> Programs {
    Programs::new()
        .with("swallows", swallows_and_lets_another_lane_in)
        .with("says-suspended", says_suspended)
        .with("waiter", waiter)
        .with("finisher", finisher)
        .with("sticker", sticker)
}

fn add(harness: &Harness, title: &str, kind: &str, plan: Option<&Plan>) -> UnitId {
    add_with(harness, title, kind, plan, &[], &[])
}

fn add_with(
    harness: &Harness,
    title: &str,
    kind: &str,
    plan: Option<&Plan>,
    needs: &[On],
    labels: &[String],
) -> UnitId {
    let payload = plan.map(|plan| serde_json::to_value(plan).unwrap());
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title,
                kind,
                needs,
                payload: payload.as_ref(),
                labels,
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn waits_on(on: Vec<On>) -> Plan {
    Plan {
        on,
        ..Plan::default()
    }
}

fn ask(harness: &Harness, name: &str) -> On {
    Tracker::new(&mut harness.store())
        .add_question(
            &NewQuestion {
                title: "Which way?",
                name: Some(name),
                ..NewQuestion::default()
            },
            harness.clock.now(),
        )
        .unwrap();
    On::Question(QuestionRef::Name(name.to_owned()))
}

fn answer(harness: &Harness, name: &str, note: &str) {
    Tracker::new(&mut harness.store())
        .answer(
            &QuestionRef::Name(name.to_owned()),
            None,
            note,
            harness.clock.now(),
        )
        .unwrap();
}

fn work_as(harness: &Harness, holder: &str, mode: Mode, not: &[&str]) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = holder.to_owned();
    setup.settings.poll = SignedDuration::from_mins(1);
    setup.settings.labels.not = not.iter().map(|label| (*label).to_owned()).collect();
    lane::work(&mut setup, &programs(), mode).unwrap()
}

fn work(harness: &Harness, mode: Mode) -> Vec<lane::Settled> {
    work_as(harness, "lane", mode, &[])
}

fn state(harness: &Harness, id: UnitId) -> (State, u32) {
    let unit = Tracker::new(&mut harness.store()).show(id).unwrap().0;
    (unit.state, unit.attempt)
}

fn events(harness: &Harness) -> Vec<(i64, String, String)> {
    harness
        .sql()
        .prepare("SELECT subject, event, actor FROM transition WHERE machine = 'unit' ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn events_of(harness: &Harness, id: UnitId) -> Vec<String> {
    events(harness)
        .into_iter()
        .filter(|(subject, ..)| *subject == id.0)
        .map(|(_, event, _)| event)
        .collect()
}

fn finished(harness: &Harness, id: UnitId) -> Value {
    let note: String = harness
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'unit' AND subject = ?1 AND event = 'finish'",
            [id.0],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(note.strip_prefix("finished: ").unwrap()).unwrap()
}

fn stands(woke: &Value, n: usize) -> &str {
    woke["things"][n]["stands"].as_str().unwrap()
}

fn tree(harness: &Harness, id: UnitId, attempt: u32) -> PathBuf {
    lane::work_tree(&harness.state_dir, id, attempt)
}

fn store_at(harness: &Harness) -> Store {
    Store::open(&harness.db, Uuid::from_u128(STORE_ID)).unwrap()
}

fn launch(harness: &Harness, tag: Option<&str>, behave: Vec<Observed>) -> JobId {
    harness.check_ends("slow", behave);
    let mut store = harness.store();
    Jobs::new(&mut store, &*harness.os)
        .launch(
            &Request {
                merge_check: false,
                sandbox: None,
                command: vec![String::from("slow")],
                dir: harness.root.clone(),
                env: BTreeMap::new(),
                output_dir: harness.state_dir.join("test-jobs"),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                stop_timeout: Duration::from_secs(10),
                time_limit: None,
                tag: tag.map(str::to_owned),
            },
            "test",
            harness.clock.now(),
        )
        .unwrap()
        .id
}

#[test]
fn a_wait_on_a_unit_lets_the_lane_work_another_and_resumes_when_it_is_done() {
    let harness = Harness::new();
    harness.check_ends("build", vec![exited(0)]);
    let waiting = add(
        &harness,
        "use the folded copies",
        "waiter",
        Some(&Plan {
            build: true,
            ..waits_on(vec![On::Unit(UnitId(2))])
        }),
    );
    let other = add(&harness, "fold the copies", "finisher", None);
    let settled = work(&harness, Mode::UntilEmpty);
    assert_eq!(settled.len(), 3);
    assert_eq!(settled[0].outcome_name(), "suspended");
    let lane_events: Vec<(i64, String)> = events(&harness)
        .into_iter()
        .map(|(subject, event, _)| (subject, event))
        .collect();
    assert_eq!(
        lane_events,
        [
            (waiting.0, String::from("claim")),
            (waiting.0, String::from("suspend")),
            (other.0, String::from("claim")),
            (other.0, String::from("finish")),
            (waiting.0, String::from("resume")),
            (waiting.0, String::from("finish")),
        ]
    );
    assert_eq!(state(&harness, waiting), (State::Done, 1));
    let woke = &finished(&harness, waiting)["woke"];
    assert_eq!(stands(woke, 0), "done");
    assert_eq!(woke["things"][0]["note"], "finished: nothing to do");
    assert_eq!(woke["gave_up"], false);
    assert_eq!(
        starts_of(&harness, "build").len(),
        1,
        "the resumed program's build step returned its recorded result"
    );
    let kinds: Vec<(i64, String, bool)> = support::effects(&harness)
        .into_iter()
        .map(|(attempt, _, kind, finished)| (attempt, kind, finished))
        .collect();
    assert_eq!(
        kinds,
        [
            (1, String::from("workspace"), true),
            (1, String::from("run"), true),
            (1, String::from("wait"), true),
        ]
    );
}

#[test]
fn a_wait_on_a_unit_wakes_when_the_owner_drops_it() {
    let harness = Harness::new();
    let waiting = add(
        &harness,
        "use the folded copies",
        "waiter",
        Some(&waits_on(vec![On::Unit(UnitId(2))])),
    );
    let other = add_with(
        &harness,
        "fold the copies",
        "finisher",
        None,
        &[],
        &[String::from("later")],
    );
    work_as(&harness, "lane", Mode::Once, &["later"]);
    assert_eq!(state(&harness, waiting), (State::Waiting, 1));
    Tracker::new(&mut harness.store())
        .drop_unit(other, "not needed after all", harness.clock.now())
        .unwrap();
    work_as(&harness, "lane", Mode::Once, &["later"]);
    assert_eq!(state(&harness, waiting), (State::Done, 1));
    let woke = &finished(&harness, waiting)["woke"];
    assert_eq!(stands(woke, 0), "dropped");
    assert_eq!(woke["things"][0]["note"], "not needed after all");
}

#[test]
fn a_wait_on_a_stuck_unit_holds_until_the_owner_moves_it_and_says_what_it_waits_on() {
    let harness = Harness::new();
    let waiting = add(
        &harness,
        "use the folded copies",
        "waiter",
        Some(&waits_on(vec![On::Unit(UnitId(2))])),
    );
    let stuck = add(&harness, "fold the copies", "sticker", None);
    let (settled, logs) = captured(|| work(&harness, Mode::UntilEmpty));
    assert_eq!(settled.len(), 2);
    assert_eq!(state(&harness, stuck).0, State::Stuck);
    assert_eq!(state(&harness, waiting), (State::Waiting, 1));
    let stopped = logs.named("lane.blocked_on_owner");
    assert_eq!(stopped.len(), 1, "{:?}", logs.0.lock().unwrap());
    assert_eq!(
        stopped[0]["waits"],
        "nothing this lane takes is queued, and everything left waits on the owner: unit 2 \"fold the copies\" is stuck: can't: no api (tracker list marks each waiting unit only the owner can move)"
    );
    let wait = Tracker::new(&mut harness.store())
        .wait_of(waiting, harness.clock.now())
        .unwrap()
        .unwrap();
    let owner: Vec<String> = wait
        .only_the_owner_moves()
        .unwrap()
        .iter()
        .map(|thing| thing.for_the_owner())
        .collect();
    assert_eq!(
        owner,
        ["unit 2 \"fold the copies\" is stuck: can't: no api"]
    );
}

#[test]
fn a_wait_that_asks_to_hear_of_a_stuck_unit_wakes_and_says_why() {
    let harness = Harness::new();
    let waiting = add(
        &harness,
        "use the folded copies",
        "waiter",
        Some(&Plan {
            stalled: true,
            ..waits_on(vec![On::Unit(UnitId(2))])
        }),
    );
    add(&harness, "fold the copies", "sticker", None);
    work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, waiting), (State::Done, 1));
    let woke = &finished(&harness, waiting)["woke"];
    assert_eq!(stands(woke, 0), "stalled");
    assert_eq!(woke["things"][0]["state"], "stuck");
    assert_eq!(woke["things"][0]["note"], "can't: no api");
}

#[test]
fn a_wait_on_two_questions_wakes_on_the_first_answer_and_waiting_for_all_waits_for_the_second() {
    let harness = Harness::new();
    let first = ask(&harness, "colour");
    let second = ask(&harness, "size");
    let waiting = add(
        &harness,
        "paint the shed",
        "waiter",
        Some(&Plan {
            then_all: true,
            ..waits_on(vec![first, second])
        }),
    );
    let (_, logs) = captured(|| work(&harness, Mode::UntilEmpty));
    assert_eq!(state(&harness, waiting), (State::Waiting, 1));
    assert_eq!(logs.named("lane.blocked_on_owner").len(), 1);
    answer(&harness, "colour", "green");
    work(&harness, Mode::UntilEmpty);
    assert_eq!(
        state(&harness, waiting),
        (State::Waiting, 1),
        "waiting for all still waits on the size"
    );
    answer(&harness, "size", "large");
    work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, waiting), (State::Done, 1));
    let note = finished(&harness, waiting);
    let woke = &note["woke"];
    assert_eq!(woke["things"][0]["on"], json!({"question": {"id": 1}}));
    assert_eq!(stands(woke, 0), "answered");
    assert_eq!(woke["things"][0]["note"], "green");
    assert_eq!(stands(woke, 1), "going");
    assert_eq!(woke["things"][1]["now"], "open");
    let all = note["all"].as_array().unwrap();
    let notes: Vec<&str> = all
        .iter()
        .map(|thing| thing["note"].as_str().unwrap())
        .collect();
    assert_eq!(notes, ["green", "large"]);
    assert_eq!(
        events_of(&harness, waiting),
        ["claim", "suspend", "resume", "suspend", "resume", "finish"]
    );
}

fn job_wait(behave: Vec<Observed>) -> (Harness, UnitId, support::Capture) {
    let harness = Harness::new();
    let job = launch(&harness, None, behave);
    let waiting = add(
        &harness,
        "score the build",
        "waiter",
        Some(&waits_on(vec![On::Job(job)])),
    );
    let (_, logs) = captured(|| work(&harness, Mode::UntilEmpty));
    assert!(
        logs.named("lane.blocked_on_owner").is_empty(),
        "a lane run until empty stays while the job runs"
    );
    (harness, waiting, logs)
}

#[test]
fn a_wait_on_a_job_wakes_when_it_exits_and_the_lane_stays_until_then() {
    let (harness, waiting, logs) = job_wait(vec![
        Observed::Running {
            pid: 7,
            memory_in_use: None,
        },
        Observed::Running {
            pid: 7,
            memory_in_use: None,
        },
        Observed::Running {
            pid: 7,
            memory_in_use: None,
        },
        exited(3),
    ]);
    assert!(!logs.named("lane.waiting").is_empty());
    assert_eq!(state(&harness, waiting), (State::Done, 1));
    let woke = &finished(&harness, waiting)["woke"];
    assert_eq!(stands(woke, 0), "job_ended");
    assert_eq!(woke["things"][0]["ending"]["how"], "exited");
    assert_eq!(woke["things"][0]["ending"]["code"], 3);
    assert!(woke["things"][0]["output"].as_str().is_some());
}

#[test]
fn a_wait_on_a_job_wakes_however_it_ended() {
    let (harness, waiting, _) = job_wait(vec![
        Observed::Running {
            pid: 7,
            memory_in_use: None,
        },
        Observed::Running {
            pid: 7,
            memory_in_use: None,
        },
        ended(How::OutOfMemory),
    ]);
    let woke = &finished(&harness, waiting)["woke"];
    assert_eq!(woke["things"][0]["ending"]["how"], "out_of_memory");
}

#[test]
fn a_wait_already_over_when_called_never_suspends() {
    let harness = Harness::new();
    let first = add(&harness, "fold the copies", "finisher", None);
    let waiting = add(
        &harness,
        "use the folded copies",
        "waiter",
        Some(&waits_on(vec![On::Unit(first)])),
    );
    work(&harness, Mode::UntilEmpty);
    assert_eq!(events_of(&harness, waiting), ["claim", "finish"]);
    assert_eq!(stands(&finished(&harness, waiting)["woke"], 0), "done");
}

#[test]
fn a_wait_that_gives_up_resumes_with_the_wait_given_up() {
    let harness = Harness::new();
    let question = ask(&harness, "colour");
    let waiting = add(
        &harness,
        "paint the shed",
        "waiter",
        Some(&Plan {
            give_up_mins: Some(10),
            ..waits_on(vec![question])
        }),
    );
    work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, waiting), (State::Done, 1));
    let woke = &finished(&harness, waiting)["woke"];
    assert_eq!(woke["gave_up"], true);
    assert_eq!(stands(woke, 0), "going");
    assert_eq!(
        events_of(&harness, waiting),
        ["claim", "suspend", "resume", "finish"]
    );
}

#[test]
fn a_wait_that_would_close_a_circle_is_refused_naming_the_units() {
    let harness = Harness::new();
    let waiting = add(
        &harness,
        "use the folded copies",
        "waiter",
        Some(&waits_on(vec![On::Unit(UnitId(2))])),
    );
    add_with(
        &harness,
        "fold the copies",
        "finisher",
        None,
        &[On::Unit(waiting)],
        &[],
    );
    work(&harness, Mode::Once);
    assert_eq!(state(&harness, waiting).0, State::Stuck);
    let note = Tracker::new(&mut harness.store())
        .show(waiting)
        .unwrap()
        .1
        .last()
        .unwrap()
        .note
        .clone();
    assert_eq!(
        note,
        "the wait was refused: unit 1 \"use the folded copies\" cannot wait on unit 2: that would close a circle, unit 2 \"fold the copies\" -> unit 1 \"use the folded copies\", so none of them could ever end"
    );
}

#[test]
fn a_wait_two_units_round_is_refused_and_a_need_that_would_close_a_wait_is_refused_too() {
    let harness = Harness::new();
    let waiting = add(
        &harness,
        "use the folded copies",
        "waiter",
        Some(&waits_on(vec![On::Unit(UnitId(2))])),
    );
    let middle = add(&harness, "fold the copies", "finisher", None);
    let last = add_with(
        &harness,
        "cut the paper",
        "finisher",
        None,
        &[On::Unit(waiting)],
        &[],
    );
    Tracker::new(&mut harness.store())
        .need(middle, &On::Unit(last), harness.clock.now())
        .unwrap();
    work(&harness, Mode::Once);
    assert_eq!(state(&harness, waiting).0, State::Stuck);
    let note = Tracker::new(&mut harness.store())
        .show(waiting)
        .unwrap()
        .1
        .last()
        .unwrap()
        .note
        .clone();
    assert!(
        note.contains("unit 2 \"fold the copies\" -> unit 3 \"cut the paper\" -> unit 1 \"use the folded copies\", so none"),
        "{note}"
    );

    let harness = Harness::new();
    let waiting = add(
        &harness,
        "use the folded copies",
        "waiter",
        Some(&waits_on(vec![On::Unit(UnitId(2))])),
    );
    let waited = add_with(
        &harness,
        "fold the copies",
        "finisher",
        None,
        &[],
        &[String::from("later")],
    );
    work_as(&harness, "lane", Mode::Once, &["later"]);
    assert_eq!(state(&harness, waiting).0, State::Waiting);
    let refused = Tracker::new(&mut harness.store())
        .need(waited, &On::Unit(waiting), harness.clock.now())
        .unwrap_err()
        .to_string();
    assert_eq!(
        refused,
        "unit 2 \"fold the copies\" cannot need unit 1 \"use the folded copies\": unit 1 already needs, waits on or filed unit 2, directly or through other units, so neither could ever start"
    );
}

#[test]
fn a_suspended_units_tree_stays_as_the_program_left_it_and_another_lane_resumes_it() {
    let harness = Harness::new();
    harness.check_ends("build", vec![exited(0)]);
    let question = ask(&harness, "colour");
    let waiting = add(
        &harness,
        "paint the shed",
        "waiter",
        Some(&Plan {
            build: true,
            ..waits_on(vec![question])
        }),
    );
    work_as(&harness, "lane-1", Mode::Once, &[]);
    assert_eq!(state(&harness, waiting), (State::Waiting, 1));
    let path = tree(&harness, waiting, 1);
    assert_eq!(
        std::fs::read_to_string(path.join(LEFT)).unwrap(),
        "left by attempt 1\n"
    );
    assert_eq!(
        support::git(&path, &["status", "--porcelain"]),
        format!("?? {LEFT}")
    );
    let branch_before = support::git(&harness.root, &["rev-parse", &harness.branch(1)]);
    work_as(&harness, "lane-1", Mode::UntilEmpty, &[]);
    assert!(
        path.join(LEFT).exists(),
        "tidy kept the waiting unit's tree"
    );
    answer(&harness, "colour", "green");
    let (_, logs) = captured(|| work_as(&harness, "lane-2", Mode::Once, &[]));
    assert_eq!(logs.named("lane.resumed")[0]["holder"], "lane-2");
    assert_eq!(state(&harness, waiting), (State::Done, 1));
    assert_eq!(starts_of(&harness, "build").len(), 1);
    let resumed_by: Vec<String> = events(&harness)
        .into_iter()
        .filter(|(_, event, _)| event == "resume")
        .map(|(_, _, actor)| actor)
        .collect();
    assert_eq!(resumed_by, ["lane-2"]);
    let left_commit = support::git(
        &harness.root,
        &["log", "-1", "--format=%P", &harness.branch(1)],
    );
    assert_eq!(
        left_commit, branch_before,
        "the work left was committed once, when the program finished, on top of the branch as it was"
    );
}

#[test]
fn two_lanes_racing_to_resume_one_unit_one_wins() {
    let harness = Harness::new();
    let question = ask(&harness, "colour");
    let waiting = add(
        &harness,
        "paint the shed",
        "waiter",
        Some(&waits_on(vec![question])),
    );
    work(&harness, Mode::Once);
    answer(&harness, "colour", "green");
    let now = harness.clock.now();
    let start = Arc::new(Barrier::new(2));
    let won: Vec<bool> = std::thread::scope(|scope| {
        let racers: Vec<_> = ["lane-1", "lane-2"]
            .into_iter()
            .map(|holder| {
                let start = start.clone();
                let mut store = store_at(&harness);
                scope.spawn(move || {
                    start.wait();
                    matches!(
                        Tracker::new(&mut store).resume(holder, TTL, now).unwrap(),
                        Resume::Resumed(_)
                    )
                })
            })
            .collect();
        racers
            .into_iter()
            .map(|racer| racer.join().unwrap())
            .collect()
    });
    assert_eq!(won.iter().filter(|won| **won).count(), 1, "{won:?}");
    assert_eq!(state(&harness, waiting), (State::Claimed, 1));
    assert_eq!(events_of(&harness, waiting), ["claim", "suspend", "resume"]);
}

#[test]
fn a_lane_whose_labels_do_not_take_a_ready_unit_leaves_it_and_says_so() {
    let harness = Harness::new();
    let question = ask(&harness, "colour");
    let waiting = add_with(
        &harness,
        "paint the shed",
        "waiter",
        Some(&waits_on(vec![question])),
        &[],
        &[String::from("paint")],
    );
    work(&harness, Mode::Once);
    answer(&harness, "colour", "green");
    let (_, logs) = captured(|| work_as(&harness, "lane-2", Mode::UntilEmpty, &["paint"]));
    assert_eq!(state(&harness, waiting), (State::Waiting, 1));
    let said = logs.named("lane.ready_under_other_labels");
    assert_eq!(said.len(), 1);
    assert_eq!(said[0]["ready"], "1");
}

#[test]
fn tidy_keeps_a_waiting_units_tree_and_jobs_until_it_is_parked_then_keeps_its_work() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    let job = launch(
        &harness,
        Some("t1.a1.s9"),
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    let waiting = add(
        &harness,
        "score the build",
        "waiter",
        Some(&waits_on(vec![On::Job(job)])),
    );
    work(&harness, Mode::Once);
    assert_eq!(state(&harness, waiting), (State::Waiting, 1));
    let path = tree(&harness, waiting, 1);
    let tidy = || {
        let mut store = harness.store();
        lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap()
    };
    let tidied = tidy();
    assert!(
        tidied.stopped.is_empty() && tidied.removed.is_empty(),
        "{tidied:?}"
    );
    assert!(path.join(LEFT).exists());
    Tracker::new(&mut harness.store())
        .park(waiting, "the owner looks at it", harness.clock.now())
        .unwrap();
    let mut stopped = Vec::new();
    for _ in 0..5 {
        let tidied = tidy();
        stopped.extend(tidied.stopped);
        if !tidied.removed.is_empty() {
            break;
        }
    }
    assert_eq!(stopped, [job]);
    assert!(!path.exists(), "the parked unit's tree was removed");
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:{LEFT}", harness.branch(1))]
        ),
        "left by attempt 1"
    );
    Tracker::new(&mut harness.store())
        .unpark(waiting, "try again", harness.clock.now())
        .unwrap();
    work(&harness, Mode::Once);
    assert_eq!(
        state(&harness, waiting),
        (State::Done, 2),
        "the unparked unit was claimed afresh, and its job had ended"
    );
}

#[test]
fn the_median_attempt_length_leaves_out_the_time_a_unit_waited() {
    let harness = Harness::new();
    let question = ask(&harness, "colour");
    let waiting = add(
        &harness,
        "paint the shed",
        "waiter",
        Some(&waits_on(vec![question])),
    );
    work(&harness, Mode::Once);
    harness.clock.advance(SignedDuration::from_hours(1));
    answer(&harness, "colour", "green");
    work(&harness, Mode::Once);
    assert_eq!(state(&harness, waiting), (State::Done, 1));
    let median = tracker::median_finished_attempt(&harness.sql(), "waiter")
        .unwrap()
        .unwrap();
    assert!(median < SignedDuration::from_mins(1), "{median}");
}

#[test]
fn a_program_that_swallows_its_suspend_cannot_touch_the_unit_another_lane_resumed() {
    let harness = Harness::new();
    let question = ask(&harness, "colour");
    let waiting = add(
        &harness,
        "paint the shed",
        "swallows",
        Some(&waits_on(vec![question])),
    );
    RACER.with(|racer| *racer.borrow_mut() = Some(harness.db.clone()));
    let settled = work_as(&harness, "lane-1", Mode::Once, &[]);
    assert_eq!(settled[0].outcome_name(), "suspended");
    let unit = Tracker::new(&mut harness.store()).show(waiting).unwrap().0;
    assert_eq!((unit.state, unit.attempt), (State::Claimed, 1));
    assert_eq!(unit.holder.as_deref(), Some("lane-2"));
    assert_eq!(events_of(&harness, waiting), ["claim", "suspend", "resume"]);
    let path = tree(&harness, waiting, 1);
    assert_eq!(
        support::git(&path, &["status", "--porcelain"]),
        format!("?? {LEFT}"),
        "nothing was committed or removed under the resumed unit"
    );
    assert_eq!(
        support::git(&harness.root, &["rev-parse", &harness.branch(1)]),
        support::git(&harness.root, &["rev-parse", "origin/main"]),
        "nothing was committed to the unit's branch"
    );
    work_as(&harness, "lane-2", Mode::Once, &[]);
    assert_eq!(state(&harness, waiting), (State::Done, 1));
}

#[test]
fn a_program_that_says_suspended_without_waiting_is_handed_back_not_left_claimed() {
    let harness = Harness::new();
    let unit = add(&harness, "pretend", "says-suspended", None);
    let settled = work(&harness, Mode::Once);
    assert_eq!(settled[0].outcome_name(), "broken");
    assert_eq!(state(&harness, unit), (State::Queued, 1));
    let note = Tracker::new(&mut harness.store())
        .show(unit)
        .unwrap()
        .1
        .last()
        .unwrap()
        .note
        .clone();
    assert!(note.contains("though no wait suspended its unit"), "{note}");
}

#[test]
fn dropping_a_waiting_unit_stops_nothing_itself_and_tidy_then_stops_its_jobs() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    let job = launch(
        &harness,
        Some("t1.a1.s9"),
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    let waiting = add(
        &harness,
        "score the build",
        "waiter",
        Some(&waits_on(vec![On::Job(job)])),
    );
    work(&harness, Mode::Once);
    Tracker::new(&mut harness.store())
        .drop_unit(waiting, "not wanted", harness.clock.now())
        .unwrap();
    assert!(
        harness.os.stops().is_empty(),
        "the drop itself stops no job"
    );
    let mut stopped = Vec::new();
    for _ in 0..5 {
        let mut store = harness.store();
        let tidied = lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
        stopped.extend(tidied.stopped);
        if !tidied.removed.is_empty() {
            break;
        }
    }
    assert_eq!(stopped, [job]);
    assert!(!tree(&harness, waiting, 1).exists());
}

#[test]
fn while_claims_are_held_a_lane_claims_only_what_a_unit_in_flight_waits_for_and_then_everything() {
    let harness = Harness::new();
    let parent = add(
        &harness,
        "use the folded copies",
        "waiter",
        Some(&waits_on(vec![On::Unit(UnitId(2))])),
    );
    let awaited = add(&harness, "fold the copies", "finisher", None);
    let under_it = add(&harness, "sort before the fold", "finisher", None);
    let unrelated = add(&harness, "something new", "finisher", None);
    Tracker::new(&mut harness.store())
        .need(awaited, &On::Unit(under_it), harness.clock.now())
        .unwrap();
    assert_eq!(work(&harness, Mode::Once)[0].outcome_name(), "suspended");
    let began = harness.clock.now();
    let give_up_at = began + SignedDuration::from_hours(1);
    let hold =
        lane::ClaimHold::begin(&harness.state_dir, "a move", give_up_at, &*harness.clock).unwrap();
    for done in [under_it, awaited, parent] {
        let settled = work(&harness, Mode::Once);
        assert_eq!(settled.len(), 1, "{settled:?}");
        assert_eq!(settled[0].unit, done);
        assert_eq!(state(&harness, done), (State::Done, 1));
    }
    assert!(work(&harness, Mode::Once).is_empty());
    assert_eq!(state(&harness, unrelated), (State::Queued, 0));
    let settled = work(&harness, Mode::UntilEmpty);
    assert_eq!(
        settled.len(),
        1,
        "a lane that works until empty waits the hold out"
    );
    assert_eq!(state(&harness, unrelated), (State::Done, 1));
    let waited = harness.clock.now().duration_since(hold.until());
    assert!(
        (SignedDuration::ZERO..=SignedDuration::from_mins(1)).contains(&waited),
        "claims go on {waited:#} after the hold's time, though its holder still runs"
    );
}

#[test]
fn while_two_holds_stand_a_lane_claims_nothing_new_and_again_once_neither_does() {
    let harness = Harness::new();
    let parent = add(
        &harness,
        "use the folded copies",
        "waiter",
        Some(&waits_on(vec![On::Unit(UnitId(2))])),
    );
    let awaited = add(&harness, "fold the copies", "finisher", None);
    assert_eq!(work(&harness, Mode::Once)[0].outcome_name(), "suspended");
    let began = harness.clock.now();
    let up = tracker::Up {
        lanes: Some(1),
        ..tracker::Up::default()
    };
    let run = tracker::Runs::new(&mut harness.store())
        .up(&up, began)
        .unwrap()
        .run
        .id;
    let give_up_at = began + SignedDuration::from_hours(1);
    let up =
        lane::ClaimHold::begin(&harness.state_dir, "a move", give_up_at, &*harness.clock).unwrap();
    let acting = tracker::Acting::new("overseer-1", "a game").unwrap();
    let until = began + SignedDuration::from_hours(2);
    lane::hold_by_hand(&harness.state_dir, run, &acting, Some(until), began).unwrap();
    assert!(work(&harness, Mode::Once).is_empty());
    drop(up);
    assert!(
        work(&harness, Mode::Once).is_empty(),
        "the hold set by hand stands after the hold of up"
    );
    assert_eq!(state(&harness, awaited), (State::Queued, 0));
    let settled = work(&harness, Mode::UntilEmpty);
    assert_eq!(settled.len(), 2, "{settled:?}");
    assert_eq!(state(&harness, parent), (State::Done, 1));
    let waited = harness.clock.now().duration_since(until);
    assert!(
        (SignedDuration::ZERO..=SignedDuration::from_mins(1)).contains(&waited),
        "claims go on {waited:#} after the hold's length"
    );
}

fn claims_by_the_wall_clock(zone: &str, hours: &str, midnight: jiff::civil::Date) -> Vec<String> {
    let zone = jiff::tz::TimeZone::get(zone).unwrap();
    let start = midnight
        .to_zoned_datetime(zone.clone())
        .unwrap()
        .timestamp();
    let clock = lane::VirtualClock::new(start).in_zone(zone.clone());
    let harness = Harness::at(start);
    let up = tracker::Up {
        lanes: Some(1),
        hours: tracker::ClaimHours::Within(hours.parse().unwrap()),
        ..tracker::Up::default()
    };
    let run = tracker::Runs::new(&mut harness.store())
        .up(&up, start)
        .unwrap()
        .run;
    let mut claims = Vec::new();
    add(&harness, "always one more", "finisher", None);
    while clock.now() < start + SignedDuration::from_hours(48) {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.clock = &clock;
        setup.settings.holder = String::from("lane-1");
        setup.settings.run = Some(run.id);
        if !lane::work(&mut setup, &programs(), Mode::Once)
            .unwrap()
            .is_empty()
        {
            let at = clock.now().to_zoned_datetime(zone.clone());
            claims.push(at.strftime("%d %H:%M").to_string());
            add(&harness, "always one more", "finisher", None);
        }
        clock.advance(SignedDuration::from_mins(30));
    }
    let open = tracker::Runs::new(&mut harness.store()).open_run().unwrap();
    assert_eq!(open, Some(run), "one run covers both nights");
    claims
}

fn every_half_hour(day: i8, from: i8, until: i8) -> impl Iterator<Item = String> {
    (from..until)
        .flat_map(move |hour| ["00", "30"].map(|minute| format!("{day:02} {hour:02}:{minute}")))
}

#[test]
fn over_two_days_a_lane_claims_only_within_the_hours_of_its_run_on_both_sides_of_midnight() {
    let first = jiff::civil::date(2026, 12, 1);
    let expected: Vec<String> = every_half_hour(1, 0, 8)
        .chain(every_half_hour(1, 22, 24))
        .chain(every_half_hour(2, 0, 8))
        .chain(every_half_hour(2, 22, 24))
        .collect();
    assert_eq!(
        claims_by_the_wall_clock("UTC", "22:00-08:00", first),
        expected
    );
}

#[test]
fn on_the_days_the_clocks_change_a_lane_claims_and_stops_at_the_wall_clock_times() {
    for (first, night_hours) in [
        (jiff::civil::date(2026, 3, 28), 7),
        (jiff::civil::date(2026, 10, 24), 9),
    ] {
        let claims = claims_by_the_wall_clock("Europe/Berlin", "22:00-08:00", first);
        let (day, next) = (first.day(), first.day() + 1);
        let evening = format!("{day:02} 22:00");
        let night = claims.iter().position(|at| *at == evening).unwrap();
        assert_eq!(night, 16, "nothing between 08:00 and 22:00: {claims:?}");
        let morning = claims
            .iter()
            .position(|at| *at == format!("{next:02} 07:30"))
            .unwrap();
        assert_eq!(morning + 1 - night, 2 * (2 + night_hours));
        assert_eq!(claims[morning + 1], format!("{next:02} 22:00"));
    }
}

#[test]
fn a_stop_time_within_the_hours_still_ends_the_claims_of_the_run() {
    let start = jiff::civil::date(2026, 12, 1)
        .at(22, 0, 0, 0)
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .unwrap()
        .timestamp();
    let harness = Harness::at(start);
    let up = tracker::Up {
        lanes: Some(1),
        hours: tracker::ClaimHours::Within("22:00-08:00".parse().unwrap()),
        until: tracker::StopTime::At(start + SignedDuration::from_hours(3)),
        ..tracker::Up::default()
    };
    let run = tracker::Runs::new(&mut harness.store())
        .up(&up, start)
        .unwrap()
        .run;
    let works = || {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.holder = String::from("lane-1");
        setup.settings.run = Some(run.id);
        lane::work(&mut setup, &programs(), Mode::UntilEmpty).unwrap()
    };
    add(&harness, "before the stop time", "finisher", None);
    assert_eq!(works().len(), 1);
    harness.clock.advance(SignedDuration::from_hours(3));
    let late = add(&harness, "after the stop time", "finisher", None);
    assert!(works().is_empty());
    assert_eq!(state(&harness, late), (State::Queued, 0));
    assert_eq!(
        harness.clock.now(),
        start + SignedDuration::from_hours(3),
        "the lane leaves at once and waits for no later hours"
    );
    assert_eq!(
        run.stops_claiming(1, harness.clock.now()),
        Some(tracker::StopsClaiming::StopTime)
    );
}
