#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use lane::{
    Check, Clock, Cx, Keyed, MissingCheckProgram, Mode, Outcome, Programs, RunCheck, Said, Settled,
    Stop, Verdict,
};
use machines::unit::State;
use os::{FoundProgram, JobSpec, StartError};
use support::{Harness, SessionPlan, ask, effects, exited, run_check, starts_of};
use tracker::{Cause, Tracker, Unit, UnitId};

const NOWHERE: &str = "no-such-program-anywhere";

fn refused(spec: &JobSpec) -> StartError {
    StartError::Refused {
        runner: os::SERVICE_MANAGER,
        name: spec.name.clone(),
        message: format!(
            "systemd-run failed with exit code 1: {} {}: No such file or directory",
            os::NO_EXECUTABLE_FOUND,
            spec.command_in_dir()[0].display()
        ),
    }
}

fn looks_programs_up() -> Harness {
    let harness = Harness::new();
    harness.os.find_programs_with(os::find_program_from);
    harness.os.refuse_start(|spec| {
        let program = &spec.command[0];
        let path = spec.env.get("PATH").map(String::as_str);
        let found = os::find_program_from(&spec.dir, program, path);
        (program != "claude" && found != FoundProgram::Runnable).then(|| refused(spec))
    });
    harness
}

fn add(harness: &Harness, check_command: &str) -> UnitId {
    Tracker::new(&mut harness.store())
        .add("greet", check_command, "unit", harness.clock.now())
        .unwrap()
}

fn session_then_gate(cx: &mut Cx<'_>, check: RunCheck) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut request = ask("Say hello.");
    request.may_run = vec![check.clone()];
    let Said::Done { candidate, .. } = cx.session(&workspace, &request)? else {
        unreachable!("the session is planned to be done");
    };
    cx.name_cause("gate failed");
    Ok(
        match cx.check(&workspace, &candidate, &[Check::Run(check)])? {
            Verdict::Pass(_) => Outcome::Finished {
                note: String::from("the gate passed"),
            },
            Verdict::Fail(findings) => Outcome::Cant { why: findings.why },
            Verdict::NoVerdict { why, .. } => Outcome::Cant { why },
        },
    )
}

fn checked_with_its_body(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    session_then_gate(cx, run_check("tests", &unit.body))
}

fn checked_in_its_own_tree(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let keyed = Keyed::reads([support::GREETING]).unwrap();
    session_then_gate(
        cx,
        RunCheck {
            keyed: Some(keyed),
            ..run_check("tests", &unit.body)
        },
    )
}

fn work(harness: &Harness, program: lane::Program) -> Vec<Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let programs = Programs::new().with("unit", program);
    lane::work(&mut setup, &programs, Mode::Once).unwrap()
}

fn sessions(harness: &Harness) -> usize {
    effects(harness)
        .iter()
        .filter(|effect| effect.2 == lane::SESSION_STEP)
        .count()
}

fn missing(program: &str) -> Cause {
    Cause::MissingCheckProgram {
        check: String::from("tests"),
        program: program.to_owned(),
    }
}

fn ended_stuck_for(harness: &Harness, unit: UnitId, program: &str) {
    let (shown, moves) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    let last = moves.last().unwrap();
    assert_eq!(shown.state, State::Stuck, "{last:?}");
    assert_eq!(last.cause, missing(program));
    assert!(
        last.note.contains("the check tests") && last.note.contains(program),
        "{last:?}"
    );
}

#[test]
fn units_whose_checks_program_does_not_exist_start_no_session_and_are_one_incident() {
    let absolute = format!("/{NOWHERE}/check");
    for command in [NOWHERE, &absolute] {
        let harness = looks_programs_up();
        let units = [(); 2].map(|()| add(&harness, command));
        for _ in units {
            work(&harness, checked_with_its_body);
        }
        for unit in units {
            ended_stuck_for(&harness, unit, command);
        }
        assert_eq!(sessions(&harness), 0);
        assert!(starts_of(&harness, "claude").is_empty());
        let stuck = tracker::stuck_units(&harness.sql()).unwrap();
        assert_eq!(stuck.len(), 2);
        assert!(stuck[0].incident.is_some());
        assert_eq!(stuck[0].incident, stuck[1].incident);
    }
}

#[test]
fn a_session_that_writes_the_checks_script_runs_and_its_gate_passes() {
    for by_its_whole_path in [false, true] {
        let harness = looks_programs_up();
        let script = if by_its_whole_path {
            lane::work_tree(&harness.state_dir, UnitId(1), 1)
                .join("check.sh")
                .display()
                .to_string()
        } else {
            String::from("./check.sh")
        };
        let unit = add(&harness, &script);
        assert_eq!(unit, UnitId(1));
        harness.sessions_know_their_unit(|_, spec| {
            os::write_program(spec.dir.join("check.sh"), "#!/bin/sh\n").unwrap();
            SessionPlan::done("hello, world")
        });
        harness.check_ends(&script, vec![exited(0)]);
        let settled = work(&harness, checked_with_its_body);
        assert!(
            matches!(&settled[0].ended, Ok(Outcome::Finished { .. })),
            "{settled:?}"
        );
        assert_eq!(sessions(&harness), 1);
    }
}

#[test]
fn a_replayed_attempt_answers_as_it_did_before_the_program_came_or_went() {
    fn answer(harness: &Harness, claim: &tracker::Claim, bin: &Path) -> Result<Said, Stop> {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let path = bin.display().to_string();
        setup.passed_env.insert(String::from("PATH"), path);
        let mut cx = Cx::new(&mut setup, claim);
        let workspace = cx.workspace()?;
        let mut request = ask("Say hello.");
        request.may_run = vec![run_check("tests", NOWHERE)];
        cx.session(&workspace, &request)
    }
    for there_at_first in [false, true] {
        let harness = looks_programs_up();
        let bin = harness.dir.path().join("bin");
        let program = bin.join(NOWHERE);
        let install = || os::write_program(&program, "#!/bin/sh\n").unwrap();
        if there_at_first {
            install();
            harness.plan(SessionPlan::done("hello, world"));
        }
        let claim = harness.claim("greet");
        let first = answer(&harness, &claim, &bin);
        if there_at_first {
            std::fs::remove_file(&program).unwrap();
        } else {
            install();
        }
        let again = answer(&harness, &claim, &bin);
        for answered in [first, again] {
            if there_at_first {
                assert!(matches!(answered, Ok(Said::Done { .. })), "{answered:?}");
            } else {
                let expected = MissingCheckProgram {
                    check: String::from("tests"),
                    program: String::from(NOWHERE),
                };
                assert!(
                    matches!(&answered, Err(Stop::MissingCheckProgram(found)) if *found == expected),
                    "{answered:?}"
                );
            }
        }
        assert_eq!(sessions(&harness), usize::from(there_at_first));
    }
}

#[test]
fn a_gates_check_that_never_launched_ends_with_the_same_cause() {
    let harness = Harness::new();
    harness
        .os
        .refuse_start(|spec| (spec.command[0] == NOWHERE).then(|| refused(spec)));
    let unit = add(&harness, NOWHERE);
    harness.plan(SessionPlan::done("hello, world"));
    work(&harness, checked_with_its_body);
    ended_stuck_for(&harness, unit, NOWHERE);
    assert_eq!(sessions(&harness), 1);
}

#[test]
fn a_script_the_session_never_wrote_ends_the_gate_with_the_same_cause() {
    let harness = looks_programs_up();
    let unit = add(&harness, "./check.sh");
    harness.plan(SessionPlan::done("hello, world"));
    work(&harness, checked_with_its_body);
    ended_stuck_for(&harness, unit, "./check.sh");
    assert_eq!(sessions(&harness), 1);
}

#[test]
fn a_fenced_check_ends_with_that_cause_only_when_its_program_is_not_there() {
    for (there, cause) in [
        (false, missing("./check.sh")),
        (true, Cause::Named(String::from("gate failed"))),
    ] {
        let harness = Harness::new();
        harness.os.find_programs_with(move |_, _, _| {
            if there {
                FoundProgram::Runnable
            } else {
                FoundProgram::Nowhere
            }
        });
        let unit = add(&harness, "./check.sh");
        harness.plan(SessionPlan::done("hello, world"));
        harness.check_ends("./check.sh", vec![exited(127)]);
        work(&harness, checked_in_its_own_tree);
        let (_, moves) = Tracker::new(&mut harness.store()).show(unit).unwrap();
        assert_eq!(moves.last().unwrap().cause, cause, "{moves:?}");
    }
}

#[test]
fn a_script_systemd_could_not_execute_is_a_failure_its_session_can_mend() {
    let harness = Harness::new();
    let unit = add(&harness, "./check.sh");
    harness.plan(SessionPlan::done("hello, world"));
    harness.check_ends("./check.sh", vec![exited(os::NOT_EXECUTED_EXIT)]);
    work(&harness, checked_with_its_body);
    let (_, moves) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(moves.last().unwrap().note, "can't: exit 203");
}
