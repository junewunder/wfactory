#![allow(clippy::unwrap_used, clippy::panic)]

mod support;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use support::{ask, check};
use test_factory::{Answer, NewUnit, Session, UnitState, rehearse};
use wf::{
    Check, Cx, Factory, On, Outcome, Run, Said, SignedDuration, Stop, Unit, Verdict, Wait, json,
};

const FIRST: &str = "first";
const SECOND: &str = "second";
const PROBE: &str = "published";
const COMMAND: &str = "count-to-ten";
const MANY: u32 = 120;

static LOOKS: AtomicU32 = AtomicU32::new(0);
static PUBLISHED: AtomicBool = AtomicBool::new(false);

fn run(name: &str) -> Run {
    Run {
        name: name.to_owned(),
        command: vec![name.to_owned()],
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn finished(note: &str) -> Outcome {
    Outcome::Finished {
        note: note.to_owned(),
    }
}

fn finishes(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(finished("done"))
}

fn hands_off(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let gate = [Check::Run(check("tests", None))];
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask(&unit.body))? else {
        panic!("the planned session is done");
    };
    let Verdict::Pass(checked) = cx.check(&workspace, &candidate, &gate)? else {
        panic!("the planned check passes");
    };
    Ok(Outcome::HandedOff(cx.hand_off(&workspace, checked, &gate)?))
}

fn waits_for_the_last_child_first(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let mut children = Vec::new();
    for title in ["one", "two"] {
        let child = NewUnit {
            title,
            kind: SECOND,
            ..NewUnit::default()
        };
        children.push(On::Unit(cx.add_unit(title, &child)?));
    }
    for child in children.into_iter().rev() {
        cx.wait_on(Wait::on([child]))?;
    }
    Ok(finished("both are done"))
}

fn on_the_probe() -> Wait {
    Wait::on([On::Probe {
        name: PROBE.to_owned(),
        arg: String::from("1.0"),
    }])
}

fn waits_on_the_probe(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    cx.wait_on(on_the_probe())?;
    Ok(finished("published"))
}

fn gives_up_on_the_probe(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let woke = cx.wait_on(Wait {
        give_up_after: Some(SignedDuration::from_hours(48)),
        ..on_the_probe()
    })?;
    Ok(finished(if woke.gave_up { "gave up" } else { "published" }))
}

fn waits_until_the_time_it_was_given(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    cx.wait_on(Wait::on([On::Time(unit.payload()?)]))?;
    Ok(finished("its time came"))
}

fn runs_once_an_attempt(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ran = cx.run(&workspace, run(COMMAND))?;
    Ok(if ran.succeeded() {
        finished("counted")
    } else {
        Outcome::HandedBack {
            why: String::from("lost count"),
        }
    })
}

fn runs_many_before_and_after_the_probe(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    for _ in 0..MANY {
        cx.run(&workspace, run(COMMAND))?;
    }
    cx.wait_on(on_the_probe())?;
    for _ in 0..MANY {
        cx.run(&workspace, run(COMMAND))?;
    }
    Ok(finished("counted"))
}

fn two_lanes(first: wf::Program, second: wf::Program) -> Factory {
    Factory::new("two-lanes")
        .program(FIRST, first)
        .program(SECOND, second)
        .queued_lane("one", &[FIRST])
        .queued_lane("two", &[SECOND])
}

fn with(program: wf::Program) -> Factory {
    Factory::new("one-lane").program(FIRST, program)
}

fn asks_the_flag(program: wf::Program) -> Factory {
    with(program).probe(PROBE, SignedDuration::from_mins(10), |_| {
        LOOKS.fetch_add(1, Ordering::SeqCst);
        let published = PUBLISHED.load(Ordering::SeqCst);
        Ok(published.then(|| String::from("it is out")))
    })
}

#[test]
fn a_unit_in_a_second_lane_waits_for_the_landing_of_one_the_first_lane_handed_off() {
    rehearse(
        || two_lanes(hands_off, finishes),
        |world| {
            let before = world.add_unit(FIRST, "Greet", "Write a greeting.");
            let after = world.add(&NewUnit {
                title: "Announce",
                kind: SECOND,
                needs: &[On::Unit(before)],
                ..NewUnit::default()
            });
            world.session(Session::new().writes("greeting", "hello").done("wrote it"));
            world.check("tests", [Answer::passes()]);
            world.run_lanes();
            assert_eq!(world.landed(), [before]);
            assert_eq!(world.state_of(after), UnitState::Done);
        },
    );
}

#[test]
fn a_parent_in_one_lane_waits_while_another_lane_works_each_of_its_children() {
    rehearse(
        || two_lanes(waits_for_the_last_child_first, finishes),
        |world| {
            world.add_unit(FIRST, "Split", "");
            world.run_lanes();
            let states: Vec<_> = world.units().iter().map(|unit| unit.state).collect();
            assert_eq!(states, [UnitState::Done; 3]);
        },
    );
}

#[test]
fn a_probe_met_at_its_second_look_wakes_the_unit_that_waits_on_it() {
    rehearse(
        || {
            with(waits_on_the_probe).probe(PROBE, SignedDuration::from_mins(10), |_| {
                let looks = LOOKS.fetch_add(1, Ordering::SeqCst) + 1;
                Ok((looks == 2).then(|| String::from("it is out")))
            })
        },
        |world| {
            let unit = world.add_unit(FIRST, "Publish", "");
            world.run_lanes();
            assert_eq!(world.state_of(unit), UnitState::Done);
            assert_eq!(LOOKS.load(Ordering::SeqCst), 2);
        },
    );
}

#[test]
fn a_probe_that_is_never_met_leaves_its_unit_waiting_until_the_test_changes_the_world() {
    rehearse(
        || asks_the_flag(waits_on_the_probe),
        |world| {
            let unit = world.add_unit(FIRST, "Publish", "");
            world.run_lanes();
            assert_eq!(world.state_of(unit), UnitState::Waiting);
            assert_eq!(LOOKS.load(Ordering::SeqCst), 10);
            PUBLISHED.store(true, Ordering::SeqCst);
            world.run_lanes();
            assert_eq!(world.state_of(unit), UnitState::Done);
        },
    );
}

#[test]
fn a_wait_gives_up_only_once_the_test_lets_its_limit_pass() {
    rehearse(
        || asks_the_flag(gives_up_on_the_probe),
        |world| {
            let unit = world.add_unit(FIRST, "Publish", "");
            world.run_lanes();
            assert_eq!(world.state_of(unit), UnitState::Waiting);
            world.time_passes(SignedDuration::from_hours(48));
            world.run_lanes();
            assert_eq!(world.state_of(unit), UnitState::Done);
            assert!(world.settled().last().unwrap().ends_with("gave up"));
        },
    );
}

#[test]
fn a_time_that_a_unit_waits_for_or_needs_comes_by_itself() {
    rehearse(
        || two_lanes(waits_until_the_time_it_was_given, finishes),
        |world| {
            let tomorrow = lane::Clock::now(&wf::SystemClock) + SignedDuration::from_hours(24);
            let unit = world.add(&NewUnit {
                title: "Tomorrow",
                kind: FIRST,
                payload: Some(&json!(tomorrow)),
                ..NewUnit::default()
            });
            let needs_a_later_time = world.add(&NewUnit {
                title: "The day after",
                kind: SECOND,
                needs: &[On::Time(tomorrow + SignedDuration::from_hours(24))],
                ..NewUnit::default()
            });
            world.run_lanes();
            assert_eq!(world.state_of(unit), UnitState::Done);
            assert_eq!(world.state_of(needs_a_later_time), UnitState::Done);
        },
    );
}

#[test]
fn a_unit_handed_back_is_worked_again_in_the_same_run_and_gets_the_next_answer() {
    rehearse(
        || with(runs_once_an_attempt),
        |world| {
            let unit = world.add_unit(FIRST, "Count", "");
            world.check(COMMAND, [Answer::fails("nine"), Answer::passes()]);
            world.run_lanes();
            let settled = world.settled();
            assert_eq!(settled.len(), 2, "{settled:?}");
            assert!(settled[0].contains("lost count"), "{settled:?}");
            assert_eq!(world.unit(unit).attempt, 2);
            assert_eq!(world.state_of(unit), UnitState::Done);
        },
    );
}

#[test]
fn jobs_of_an_earlier_run_of_the_lanes_do_not_count_toward_the_limit_of_a_later_one() {
    rehearse(
        || asks_the_flag(runs_many_before_and_after_the_probe),
        |world| {
            let unit = world.add_unit(FIRST, "Count", "");
            world.check(COMMAND, [Answer::passes()]);
            world.run_lanes();
            assert_eq!(world.state_of(unit), UnitState::Waiting);
            PUBLISHED.store(true, Ordering::SeqCst);
            world.run_lanes();
            assert_eq!(world.state_of(unit), UnitState::Done);
        },
    );
}

#[test]
fn units_that_together_start_more_jobs_than_one_attempt_may_all_come_to_rest() {
    rehearse(
        || asks_the_flag(runs_many_before_and_after_the_probe),
        |world| {
            let units = ["one", "two"].map(|title| world.add_unit(FIRST, title, ""));
            world.check(COMMAND, [Answer::passes()]);
            world.run_lanes();
            assert_eq!(
                units.map(|unit| world.state_of(unit)),
                [UnitState::Waiting; 2]
            );
        },
    );
}
