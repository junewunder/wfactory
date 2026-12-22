#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, Sender, channel};

use jiff::{SignedDuration, Timestamp};
use jobs::{Jobs, Policy, Request};
use lane::{Gated, RunCheck, StackLander, ToGate};
use machines::job::State;
use os::{End, How, Memory, Observed, Scripted};
use store::Store;
use uuid::Uuid;

use super::{GATE_TAG, GateJobs, LEFT_BY_AN_EARLIER_LANDER, NOT_SET_UP, land};
use crate::cli::StackLanderArgs;
use crate::output::Output;

const TERM: i32 = 15;
const COMMIT: &str = "a3f1c5";
const MOMENT: SignedDuration = SignedDuration::from_millis(1);

struct Fixture {
    dir: tempfile::TempDir,
    os: Scripted,
    check: RunCheck,
    signals: Sender<i32>,
    ended_by: Receiver<i32>,
}

fn ended(how: How) -> Observed {
    Observed::Ended(End {
        how,
        ended_at: None,
        memory_peak: None,
        cpu_ns: None,
        timed_out: false,
    })
}

fn running() -> Observed {
    Observed::Running {
        pid: 7,
        memory_in_use: None,
    }
}

fn now() -> Timestamp {
    Timestamp::UNIX_EPOCH
}

impl Fixture {
    fn new() -> Fixture {
        let (signals, ended_by) = channel();
        let os = Scripted::new();
        os.on_stop(|_| Some(ended(How::Signaled { signal: TERM })));
        Fixture {
            dir: tempfile::tempdir().unwrap(),
            os,
            check: RunCheck {
                name: String::from("suite"),
                command: vec![String::from("run-suite")],
                time_limit: SignedDuration::from_mins(5),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                keyed: None,
                red_at_base: None,
            },
            signals,
            ended_by,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn store(&self) -> Store {
        Store::open(&self.path("state.db"), Uuid::from_u128(1)).unwrap()
    }

    fn jobs<'a>(&'a self, store: &'a mut Store, clock: &'a dyn Fn() -> Timestamp) -> GateJobs<'a> {
        GateJobs {
            store,
            os: &self.os,
            policy: Policy::default(),
            check: &self.check,
            env: BTreeMap::from([(String::from("PATH"), String::from("/usr/bin"))]),
            output_dir: self.path("jobs"),
            poll: MOMENT,
            room_poll: MOMENT,
            clock,
            ended_by: &self.ended_by,
            ended: None,
        }
    }

    fn gate(&self, clock: &dyn Fn() -> Timestamp) -> Gated {
        self.jobs(&mut self.store(), clock)
            .gate(&ToGate {
                tree: self.dir.path(),
                commit: COMMIT,
                pull_requests: &[3],
            })
            .unwrap()
    }

    fn lands(&self, gh_says: &str, once: bool) -> anyhow::Result<ExitCode> {
        let gh = self.path("gh");
        os::write_program(&gh, format!("#!/bin/sh\necho '{gh_says}'\n")).unwrap();
        let mut lander = StackLander::new(
            lane::Gh {
                program: gh,
                ..lane::Gh::default()
            },
            lane::Repo::new(self.dir.path()),
            self.dir.path(),
            "gate",
        );
        land(
            &mut lander,
            &mut self.jobs(&mut self.store(), &now),
            &StackLanderArgs {
                once,
                idle: SignedDuration::from_mins(5),
                most: 16,
            },
            Output { json: false },
        )
    }
}

#[test]
fn a_gate_runs_as_a_job_of_its_check_in_the_stacks_tree() {
    let fixture = Fixture::new();
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 0 })]);
    assert_eq!(fixture.gate(&now), Gated::Passed);
    let starts = fixture.os.starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].command, ["run-suite"]);
    assert_eq!(starts[0].dir, fixture.dir.path());
    let mut store = fixture.store();
    let job = Jobs::new(&mut store, &fixture.os)
        .tagged_from(GATE_TAG)
        .unwrap();
    assert_eq!(job.len(), 1);
    assert_eq!(
        starts[0].time_limit,
        Some(fixture.check.time_limit.unsigned_abs())
    );
}

#[test]
fn a_gate_that_exits_red_fails_with_the_end_of_its_output() {
    let fixture = Fixture::new();
    fixture.os.on_start(|spec| {
        std::fs::write(&spec.output, "test a ... FAILED\n").unwrap();
        vec![ended(How::Exited { code: 101 })]
    });
    let Gated::Failed { why, output } = fixture.gate(&now) else {
        panic!("a red gate passed");
    };
    assert!(why.starts_with("suite: ") && why.contains("101"), "{why}");
    assert_eq!(output, "test a ... FAILED\n");
}

#[test]
fn a_gate_killed_for_memory_gives_no_verdict() {
    let fixture = Fixture::new();
    fixture.os.on_start(|_| vec![ended(How::OutOfMemory)]);
    assert!(matches!(fixture.gate(&now), Gated::NoVerdict { .. }));
}

#[test]
fn a_gate_waits_until_the_machine_has_the_memory_its_check_names() {
    let mut fixture = Fixture::new();
    fixture.check.memory_needed = Some(8 << 30);
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 0 })]);
    fixture.os.set_available(Memory::Known { bytes: 1 << 30 });
    let asked = Cell::new(0);
    let clock = || {
        asked.set(asked.get() + 1);
        if asked.get() == 3 {
            assert_eq!(fixture.os.starts().len(), 0);
            fixture.os.set_available(Memory::Known { bytes: 64 << 30 });
        }
        now()
    };
    assert_eq!(fixture.gate(&clock), Gated::Passed);
    assert!(asked.get() >= 3);
    assert_eq!(fixture.os.starts().len(), 1);
}

#[test]
fn a_signal_stops_the_gate_it_finds_running_and_starts_no_other() {
    let fixture = Fixture::new();
    let signals = fixture.signals.clone();
    fixture.os.on_start(move |_| {
        signals.send(TERM).unwrap();
        vec![running()]
    });
    let mut store = fixture.store();
    let mut jobs = fixture.jobs(&mut store, &now);
    let asked = ToGate {
        tree: fixture.dir.path(),
        commit: COMMIT,
        pull_requests: &[3],
    };
    for _ in 0..2 {
        assert_eq!(
            jobs.gate(&asked).unwrap(),
            Gated::NoVerdict {
                why: crate::job::interrupted_by(TERM)
            }
        );
    }
    assert_eq!(fixture.os.starts().len(), 1);
    assert_eq!(fixture.os.stops().len(), 1);
}

#[test]
fn a_new_lander_stops_the_gate_a_killed_one_left_running() {
    let fixture = Fixture::new();
    fixture.os.on_start(|_| vec![running()]);
    let mut store = fixture.store();
    std::fs::create_dir_all(fixture.path("jobs")).unwrap();
    let request = Request {
        sandbox: None,
        command: fixture.check.command.clone(),
        dir: fixture.dir.path().to_path_buf(),
        env: BTreeMap::new(),
        output_dir: fixture.path("jobs"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
        time_limit: None,
        tag: Some(format!("{GATE_TAG}{COMMIT}:0")),
    };
    let left = Jobs::new(&mut store, &fixture.os)
        .launch(&request, "stack-lander", now())
        .unwrap();
    fixture
        .jobs(&mut store, &now)
        .stop_what_an_earlier_lander_left()
        .unwrap();
    let (job, moves) = Jobs::new(&mut store, &fixture.os).show(left.id).unwrap();
    assert_eq!(job.state, State::Stopped);
    assert!(
        moves
            .iter()
            .any(|moved| moved.note == LEFT_BY_AN_EARLIER_LANDER),
        "{moves:?}"
    );
}

#[test]
fn once_makes_one_round_and_says_what_failed_it() {
    assert_eq!(Fixture::new().lands("[]", true).unwrap(), ExitCode::SUCCESS);
    let failed = Fixture::new().lands("no pull requests here", true);
    assert!(
        failed
            .unwrap_err()
            .to_string()
            .contains("no pull requests here")
    );
}

#[test]
fn a_round_that_failed_leaves_the_lander_running_until_a_signal_ends_it() {
    let fixture = Fixture::new();
    fixture.signals.send(TERM).unwrap();
    assert_eq!(
        fixture.lands("no pull requests here", false).unwrap(),
        ExitCode::from(143)
    );
}

#[test]
fn a_factory_that_names_no_stack_gate_is_told_what_to_add() {
    let dir = tempfile::tempdir().unwrap();
    let refused = crate::Factory::new("toy")
        .land_stacks(
            &StackLanderArgs {
                once: true,
                idle: SignedDuration::from_mins(1),
                most: 16,
            },
            Path::new(dir.path()),
            &now,
            Output { json: false },
        )
        .unwrap_err();
    assert_eq!(refused.to_string(), NOT_SET_UP);
}
