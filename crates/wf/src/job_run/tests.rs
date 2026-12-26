use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, Sender, channel};

use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, Jobs, Request};
use os::{End, How, JobName, Memory, Observed, StartError};
use store::Store;
use test_services::Scripted;

use super::{Asked, FIRST_RUN_NEED, Gave, first_run_need, tag_of_every_run};
use crate::output::Output;

const GIB: u64 = 1 << 30;

fn ended(how: How, memory_peak: Option<u64>) -> Observed {
    Observed::Ended(End {
        how,
        ended_at: None,
        memory_peak,
        cpu_ns: None,
        timed_out: false,
        asleep: None,
    })
}

fn machine_with(available: u64) -> Scripted {
    let os = Scripted::new();
    os.set_available(Memory::Known { bytes: available });
    os
}

struct Shell {
    dir: tempfile::TempDir,
    command: Vec<String>,
    _tells: Sender<i32>,
    ended_by: Receiver<i32>,
}

impl Shell {
    fn typing(command: &[&str]) -> Shell {
        let (tells, ended_by) = channel();
        Shell {
            dir: tempfile::tempdir().unwrap(),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            _tells: tells,
            ended_by,
        }
    }

    fn store(&self) -> Store {
        crate::commands::open_a_store_of_a_test(
            &self.dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        )
    }

    fn asked<'a>(&'a self, clock: &'a dyn Fn() -> Timestamp) -> Asked<'a> {
        Asked {
            command: &self.command,
            dir: self.dir.path().to_path_buf(),
            env: BTreeMap::new(),
            output_dir: self.dir.path().to_path_buf(),
            first_run_need: FIRST_RUN_NEED,
            room_poll: SignedDuration::from_millis(1),
            poll: SignedDuration::from_millis(1),
            ended_by: &self.ended_by,
            clock,
        }
    }

    fn runs(&self, os: &Scripted) -> (ExitCode, Job, Option<String>) {
        let mut store = self.store();
        let mut jobs = Jobs::new(&mut store, os);
        let code = self
            .asked(&|| Timestamp::UNIX_EPOCH)
            .run(&mut jobs, Output::ASIDE)
            .unwrap();
        let job = jobs.list(None).unwrap().pop().unwrap();
        let why = Gave::read(&jobs, &job).unwrap().why;
        (code, job, why)
    }
}

#[test]
fn a_run_exits_as_its_command_did_and_above_125_with_the_reason_when_it_gave_no_code() {
    for (how, code, why) in [
        (How::Exited { code: 0 }, 0, None),
        (How::Exited { code: 7 }, 7, None),
        (
            How::Signaled { signal: 11 },
            139,
            Some("exit 139: signal 11 ended job 1"),
        ),
        (
            How::OutOfMemory,
            137,
            Some(
                "exit 137: job 1 was killed because memory ran out, after it had used up to 6.0 GiB",
            ),
        ),
    ] {
        let os = machine_with(64 * GIB);
        os.on_start(move |_| vec![ended(how, Some(6 * GIB))]);
        let (exit, _, said) = Shell::typing(&["make"]).runs(&os);
        assert_eq!(exit, ExitCode::from(code), "{how:?}");
        assert_eq!(said.as_deref(), why, "{how:?}");
    }
}

#[test]
fn a_command_that_could_not_start_exits_126_and_says_why() {
    let os = machine_with(64 * GIB);
    os.fail_start(StartError::Unreachable(os::Unreachable {
        runner: os::SERVICE_MANAGER,
        why: String::from("no bus"),
    }));
    let (exit, _, said) = Shell::typing(&["make"]).runs(&os);
    assert_eq!(exit, ExitCode::from(126));
    assert!(
        said.as_deref().is_some_and(|said| said
            .starts_with("exit 126: job 1 was lost: launch_failed: ")
            && said.contains("no bus")),
        "{said:?}"
    );
}

#[test]
fn a_program_that_was_never_executed_exits_126_and_a_203_after_output_is_the_commands_own() {
    let os = machine_with(64 * GIB);
    os.on_start(|_| vec![ended(How::Exited { code: 203 }, None)]);
    let (exit, _, said) = Shell::typing(&["sh"]).runs(&os);
    assert_eq!(exit, ExitCode::from(126));
    assert_eq!(
        said.as_deref(),
        Some(
            "exit 126: job 1 never ran sh: the file is there, but the system could not execute it (systemd's exit 203, with no output). If it is a script, check that the interpreter on its first line exists"
        )
    );

    os.on_start(|spec| {
        std::fs::write(&spec.output, "ran\n").unwrap();
        vec![ended(How::Exited { code: 203 }, None)]
    });
    let (exit, _, said) = Shell::typing(&["sh"]).runs(&os);
    assert_eq!((exit, said), (ExitCode::from(203), None));
}

#[test]
fn a_launch_refused_for_its_program_exits_127_when_there_is_none_and_126_when_it_is_not_executable()
{
    let refused = |shell: &Shell| {
        let os = machine_with(64 * GIB);
        os.fail_start(StartError::Refused {
            runner: os::SERVICE_MANAGER,
            name: JobName::new("wf-refused-1").unwrap(),
            message: String::from("no"),
        });
        let (exit, _, said) = shell.runs(&os);
        (exit, said.unwrap())
    };
    assert_eq!(
        refused(&Shell::typing(&["wf-no-such-program"])),
        (
            ExitCode::from(127),
            String::from("exit 127: job 1 found no program wf-no-such-program")
        )
    );
    let shell = Shell::typing(&["./notes"]);
    let notes = shell.dir.path().join("notes");
    std::fs::write(&notes, "").unwrap();
    assert_eq!(
        refused(&shell),
        (
            ExitCode::from(126),
            format!(
                "exit 126: job 1 never ran ./notes: {} is not marked executable",
                shell.dir.path().join("./notes").display()
            )
        )
    );
}

#[test]
fn a_first_run_asks_for_the_default_and_the_next_is_admitted_by_the_peak_of_the_first() {
    let shell = Shell::typing(&["make"]);
    let os = machine_with(64 * GIB);
    os.on_start(|_| vec![ended(How::Exited { code: 0 }, Some(9 * GIB))]);
    let _ = shell.runs(&os);
    let _ = shell.runs(&os);
    let starts = os.starts();
    let peaks: Vec<_> = starts
        .iter()
        .map(|spec| spec.memory_earlier_peak.map(|peak| peak.bytes))
        .collect();
    assert_eq!(peaks, [None, Some(9 * GIB)]);
    assert_eq!(starts[0].memory_needed, Some(FIRST_RUN_NEED));
}

#[test]
fn a_first_run_needs_4_gib_or_a_quarter_of_a_smaller_machine() {
    let of = |bytes| first_run_need(&Memory::Known { bytes });
    assert_eq!(of(64 * GIB), 4 * GIB);
    assert_eq!(of(8 * GIB), 2 * GIB);
    let unread = Memory::Unknown {
        why: String::from("unread"),
    };
    assert_eq!(first_run_need(&unread), 4 * GIB);
}

#[test]
fn a_run_waits_through_memory_pressure_and_starts_once_it_is_normal() {
    let shell = Shell::typing(&["make"]);
    let os = machine_with(9 * GIB);
    let mut store = shell.store();
    let mut jobs = Jobs::new(&mut store, &os);
    let tries = Cell::new(0);
    let clock = || {
        assert!(os.starts().is_empty());
        os.set_memory_pressure(match tries.get() {
            0 => os::MemoryPressure::Warning,
            1 => os::MemoryPressure::Critical,
            2 => os::MemoryPressure::Normal,
            _ => panic!("start the waiting job once memory pressure is normal"),
        });
        tries.set(tries.get() + 1);
        Timestamp::UNIX_EPOCH
    };
    let mut asked = shell.asked(&clock);
    asked.first_run_need = 2 * GIB;
    asked.start_or_join(&mut jobs).unwrap().unwrap();
    assert_eq!(
        tries.get(),
        3,
        "wait for normal memory pressure before starting"
    );
    assert_eq!(os.starts().len(), 1);
}

#[test]
fn a_run_waiting_for_room_joins_the_same_command_once_another_shell_started_it() {
    let shell = Shell::typing(&["make"]);
    let os = machine_with(0);
    os.on_start(|_| {
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }]
    });
    let request = Request {
        command: shell.command.clone(),
        dir: shell.dir.path().to_path_buf(),
        env: BTreeMap::new(),
        output_dir: shell.dir.path().to_path_buf(),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        merge_check: false,
        stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
        time_limit: None,
        tag: Some(format!(
            "{}1",
            tag_of_every_run(&shell.command, shell.dir.path())
        )),
        sandbox: None,
    };
    let looks = Cell::new(0);
    let clock = || {
        looks.set(looks.get() + 1);
        if looks.get() == 3 {
            Jobs::new(&mut shell.store(), &os)
                .launch(&request, "another shell", Timestamp::UNIX_EPOCH)
                .unwrap();
        }
        Timestamp::UNIX_EPOCH
    };
    let mut store = shell.store();
    let mut jobs = Jobs::new(&mut store, &os);
    let under_way = shell
        .asked(&clock)
        .start_or_join(&mut jobs)
        .unwrap()
        .unwrap();
    assert_eq!((under_way.job.id, under_way.joined), (JobId(1), true));
    assert_eq!(os.starts().len(), 1);
}

#[test]
fn a_run_is_the_same_only_with_the_same_words_in_the_same_directory() {
    let tag = |words: &[&str], dir: &str| {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        tag_of_every_run(&words, Path::new(dir))
    };
    let one = tag(&["make", "a b"], "/here");
    assert_eq!(one, tag(&["make", "a b"], "/here"));
    assert_ne!(one, tag(&["make", "a", "b"], "/here"));
    assert_ne!(one, tag(&["make", "a b"], "/there"));
}
