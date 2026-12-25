#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::Duration;

use os::{
    Curve, EarlierPeak, HeldPeak, How, JobName, JobSpec, Observed, Os, Sandbox, StartError,
    Supervised,
};
use rustix::process::{Pid, Signal, getpgid, getsid, kill_process, kill_process_group};
use support::{Runner, until, until_output};
use test_services::command_in_world;

type Unit = support::Unit<Supervised>;

const STARTS_A_JOB_IN: &str = "WF_TEST_STARTS_A_JOB_IN";
const STARTS_IT_NAMED: &str = "WF_TEST_STARTS_A_JOB_NAMED";
const STARTS_IT_BY: &str = "WF_TEST_STARTS_A_JOB_BY";
const STARTED: &str = "the job was started";
const SUPERVISOR: &str = env!("CARGO_BIN_EXE_supervise-job");
const COUNTS: &str = "n=0; while :; do n=$((n+1)); echo tick-$n; sleep 0.1; done";

#[test]
fn a_process_made_only_to_start_a_job_for_the_test_that_kills_it() {
    let Some(dir) = std::env::var_os(STARTS_A_JOB_IN) else {
        return;
    };
    let unit = std::mem::ManuallyDrop::new(Unit {
        os: Supervised::apart_in(Path::new(&dir))
            .by_the_program(std::env::var_os(STARTS_IT_BY).unwrap()),
        name: JobName::new(std::env::var(STARTS_IT_NAMED).unwrap()).unwrap(),
        dir: tempfile::tempdir_in(&dir).unwrap(),
    });
    let spec = JobSpec {
        dir: dir.clone().into(),
        output: Path::new(&dir).join("job.out"),
        ..promising(&unit, &["sh", "-c", COUNTS])
    };
    unit.os.start(&spec).unwrap();
    println!("\n{STARTED}");
    std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
}

fn another_process_starting(unit: &Unit, by_the_program: &Path) -> Child {
    command_in_world(std::env::args_os().next().unwrap(), unit.dir.path())
        .args([
            "--exact",
            "a_process_made_only_to_start_a_job_for_the_test_that_kills_it",
            "--nocapture",
        ])
        .env(STARTS_A_JOB_IN, unit.dir.path())
        .env(STARTS_IT_NAMED, unit.name.as_str())
        .env(STARTS_IT_BY, by_the_program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap()
}

fn started_by_another_process(unit: &Unit) -> Child {
    let mut starter = another_process_starting(unit, Path::new(SUPERVISOR));
    let mut lines = BufReader::new(starter.stdout.take().unwrap()).lines();
    assert!(lines.any(|line| line.unwrap() == STARTED));
    starter
}

fn pid_of(seen: &Observed) -> Pid {
    match seen {
        Observed::Running { pid, .. } => Pid::from_raw(pid.cast_signed()).unwrap(),
        other => panic!("not running: {other:?}"),
    }
}

#[test]
fn a_job_goes_on_after_the_process_group_that_started_it_is_killed_and_is_found_by_name() {
    let unit = Unit::new("outlives");
    let mut starter = started_by_another_process(&unit);
    let group = Pid::from_child(&starter);
    let job = pid_of(&unit.observe());
    assert_eq!(getpgid(Some(job)).unwrap(), job);
    assert_ne!(getsid(Some(job)).unwrap(), getsid(None).unwrap());

    kill_process_group(group, Signal::KILL).unwrap();
    starter.wait().unwrap();
    let ticks = || {
        let output = std::fs::read_to_string(unit.output()).unwrap();
        output.lines().count()
    };
    let when_killed = ticks();
    until_output(&unit, &format!("tick-{}\n", when_killed + 3));
    assert_eq!(
        unit.os.names("wf-test-").unwrap(),
        std::slice::from_ref(&unit.name)
    );
    assert_eq!(pid_of(&unit.observe()), job);
    assert_eq!(
        unit.os.job_of_process(job.as_raw_pid().cast_unsigned()),
        Some(unit.name.clone())
    );
    assert_eq!(unit.os.job_of_process(std::process::id()), None);

    unit.os.stop(&unit.name).unwrap();
    assert_eq!(unit.ended().how, How::Signaled { signal: 15 });
}

#[test]
fn a_started_job_runs_as_soon_as_start_returns_and_the_starter_keeps_no_child() {
    let unit = Unit::new("atonce");
    unit.start(&["sleep", "60"]);
    let seen = unit.observe();
    assert!(matches!(seen, Observed::Running { .. }), "{seen:?}");
    let listed = os::Processes::list(&os::Ps::default()).unwrap();
    let supervisor = listed
        .iter()
        .find(|listed| {
            listed.command.contains(os::DETACHED) && listed.command.contains(unit.name.as_str())
        })
        .unwrap();
    assert_ne!(supervisor.parent, std::process::id());
}

#[test]
fn what_a_later_change_adds_and_a_service_are_refused_and_nothing_is_started() {
    let unit = Unit::new("refused");
    let asked = || unit.spec(&["true"]);
    let fenced = JobSpec {
        sandbox: Some(Sandbox {
            hidden: Vec::new(),
            writable: Vec::new(),
            read_only: Vec::new(),
        }),
        ..asked()
    };
    let refused = unit.os.start(&fenced).unwrap_err();
    assert!(
        matches!(&refused, StartError::SandboxRefused { message, .. } if message.contains("fence")),
        "{refused:?}"
    );
    let capped = JobSpec {
        memory_max: Some(1 << 30),
        ..asked()
    };
    let refused = unit.os.start(&capped).unwrap_err();
    assert!(
        matches!(&refused, StartError::Refused { message, .. } if message.contains("memory cap")),
        "{refused:?}"
    );
    assert_eq!(unit.os.names("").unwrap(), []);
    assert!(!unit.output().exists());

    let service = os::Service {
        name: unit.name.clone(),
        description: String::from("a service"),
        command: vec![String::from("true")],
        dir: unit.dir.path().to_owned(),
        env: std::collections::BTreeMap::new(),
        output: unit.output(),
    };
    let refused = unit.os.install_service(&service).unwrap_err().to_string();
    assert!(refused.contains("no persistent services"), "{refused}");
}

#[test]
fn a_program_that_supervises_nothing_is_an_error_of_start_and_frees_the_name() {
    let unit = Unit::new("nosupervisor");
    for (program, says) in [
        ("/nonexistent/supervisor", "could not be started"),
        ("false", "ended before it ran the command"),
    ] {
        let os = unit.os.clone().by_the_program(program);
        let refused = os.start(&unit.spec(&["true"])).unwrap_err();
        assert!(
            matches!(&refused, StartError::NotAsked { message, .. } if message.contains(says)),
            "{refused:?}"
        );
        assert_eq!(unit.observe(), Observed::Absent);
    }
    unit.start(&["true"]);
    assert_eq!(unit.ended().how, How::Exited { code: 0 });
}

fn promising(unit: &Unit, command: &[&str]) -> JobSpec {
    JobSpec {
        memory_needed: Some(3 << 30),
        memory_earlier_peak: Some(EarlierPeak {
            bytes: 2 << 30,
            counts_files: false,
        }),
        memory_earlier_curve: Curve::parse("0:2048,3:1024"),
        slots: vec![String::from("heavy"), String::from("gpu")],
        launched_at: jiff::Timestamp::from_second(1_800_000_000).unwrap(),
        ..unit.spec(command)
    }
}

struct StallingSupervisor {
    program: PathBuf,
    asked: PathBuf,
    may_go_on: PathBuf,
}

impl StallingSupervisor {
    fn of(unit: &Unit) -> StallingSupervisor {
        let dir = unit.dir.path();
        let stalling = StallingSupervisor {
            program: dir.join("stalling-supervisor"),
            asked: dir.join("asked"),
            may_go_on: dir.join("may-go-on"),
        };
        let script = format!(
            "#!/bin/sh\ntouch {asked}\nwhile [ ! -e {may_go_on} ]; do [ -e {asked} ] || exit 1; sleep 0.05; done\nexec {SUPERVISOR} \"$@\"\n",
            asked = stalling.asked.display(),
            may_go_on = stalling.may_go_on.display(),
        );
        os::write_program(&stalling.program, script).unwrap();
        stalling
    }

    fn until_asked(&self) {
        test_services::until("the supervisor to be asked for the job", || {
            self.asked.exists()
        });
    }
}

fn assert_holds_as_a_starting_job(unit: &Unit) {
    let spec = promising(unit, &[]);
    let promised = unit.os.promised().unwrap();
    let [held] = promised.as_slice() else {
        panic!("{promised:?}");
    };
    assert_eq!(held.name, unit.name);
    assert!(!held.started);
    assert_eq!(held.memory_needed, spec.memory_needed);
    assert_eq!(held.slots, spec.slots);
    assert_eq!(held.launched_at, Some(spec.launched_at));
}

#[test]
fn a_job_holds_what_it_promised_before_its_supervisor_has_answered() {
    let unit = Unit::new("startingholds");
    let stalling = StallingSupervisor::of(&unit);
    let os = unit.os.clone().by_the_program(&stalling.program);
    let spec = promising(&unit, &["sleep", "60"]);
    std::thread::scope(|scope| {
        let start = scope.spawn(move || os.start(&spec));
        stalling.until_asked();
        assert_eq!(unit.observe(), Observed::Starting);
        assert_holds_as_a_starting_job(&unit);
        std::fs::write(&stalling.may_go_on, "").unwrap();
        start.join().unwrap().unwrap();
    });
    let promised = unit.os.promised().unwrap();
    assert!(
        matches!(promised.as_slice(), [held] if held.started),
        "{promised:?}"
    );
}

#[test]
fn a_starting_job_whose_launcher_is_gone_holds_nothing() {
    let unit = Unit::new("launchergone");
    let stalling = StallingSupervisor::of(&unit);
    let mut starter = another_process_starting(&unit, &stalling.program);
    stalling.until_asked();
    assert_holds_as_a_starting_job(&unit);
    starter.kill().unwrap();
    starter.wait().unwrap();
    assert_eq!(unit.os.promised(), Ok(Vec::new()));
    let record = std::fs::read_to_string(record_of(&unit)).unwrap();
    assert!(record.contains("\"starting\""), "{record}");
}

#[test]
fn a_job_holds_what_it_promised_while_it_runs_and_while_it_is_stopped_and_nothing_once_it_ended() {
    let unit = Unit::new("promises");
    let mut spec = promising(&unit, &["sh", "-c", "trap '' TERM; echo trapped; sleep 60"]);
    spec.stop_timeout = Duration::from_secs(60);
    unit.os.start(&spec).unwrap();
    until_output(&unit, "trapped");
    let job = pid_of(&unit.observe());
    let peak = HeldPeak {
        bytes: 1 << 30,
        read_at: spec.launched_at,
        had_gap: false,
    };
    unit.os.keep_held_peak(&unit.name, Some(peak)).unwrap();
    let promised = unit.os.promised().unwrap();
    let [held] = promised.as_slice() else {
        panic!("{promised:?}");
    };
    assert_eq!(held.name, unit.name);
    assert!(held.started);
    assert_eq!(held.memory_needed, spec.memory_needed);
    assert_eq!(held.earlier_peak, spec.memory_earlier_peak);
    assert_eq!(held.earlier_curve, spec.memory_earlier_curve);
    assert_eq!(held.slots, spec.slots);
    assert_eq!(held.launched_at, Some(spec.launched_at));
    assert_eq!(held.peak, Some(peak));
    assert_eq!(held.held.known(), None);

    unit.os.stop(&unit.name).unwrap();
    let record = record_of(&unit);
    test_services::until("the job to be stopping", || {
        std::fs::read_to_string(&record)
            .unwrap()
            .contains("stopping")
    });
    assert_eq!(unit.os.promised().unwrap(), promised);
    kill_process(job, Signal::KILL).unwrap();
    unit.ended();
    test_services::until("the ended job to hold nothing", || {
        unit.os.promised().unwrap().is_empty()
    });
}

#[test]
fn a_job_whose_supervisor_died_holds_what_it_promised_until_its_last_process_is_gone() {
    let unit = Unit::new("orphanholds");
    let command = ["sh", "-c", "sleep 60 & echo left-$!; wait"];
    let (job, _) = left_by_its_supervisor(&unit, &promising(&unit, &command));
    until_output(&unit, "left-");
    let output = std::fs::read_to_string(unit.output()).unwrap();
    let child: i32 = output
        .trim()
        .strip_prefix("left-")
        .unwrap()
        .parse()
        .unwrap();
    let holds = || {
        let promised = unit.os.promised().unwrap();
        promised.iter().any(|promised| promised.name == unit.name)
    };
    assert!(holds());
    kill_process(job, Signal::KILL).unwrap();
    test_services::until("the command to be gone", || {
        os::Processes::process(&os::Ps::default(), job.as_raw_pid().cast_unsigned())
            .unwrap()
            .is_none_or(|listed| listed.ended)
    });
    assert!(holds());
    kill_process(Pid::from_raw(child).unwrap(), Signal::KILL).unwrap();
    test_services::until("the job to hold nothing", || !holds());
}

fn record_of(unit: &Unit) -> PathBuf {
    unit.dir
        .path()
        .join("supervised-jobs")
        .join(unit.name.as_str())
        .join("record.json")
}

fn left_by_its_supervisor(unit: &Unit, spec: &JobSpec) -> (Pid, Observed) {
    unit.os.start(spec).unwrap();
    let job = pid_of(&unit.observe());
    let listed = os::Processes::list(&os::Ps::default()).unwrap();
    let of_the_job = listed
        .iter()
        .find(|listed| listed.process.pid == job.as_raw_pid().cast_unsigned())
        .unwrap();
    let supervisor = Pid::from_raw(of_the_job.parent.cast_signed()).unwrap();
    kill_process(supervisor, Signal::KILL).unwrap();
    let seen = until(&unit.os, &unit.name, |seen| {
        !matches!(seen, Observed::Running { .. })
    });
    (job, seen)
}

#[test]
fn a_job_whose_supervisor_is_gone_is_unknown_and_never_said_to_run_or_to_be_stopped() {
    let unit = Unit::new("orphan");
    let (job, seen) = left_by_its_supervisor(&unit, &unit.spec(&["sleep", "60"]));
    assert!(
        matches!(&seen, Observed::Unknown { why } if why.contains("did not write how the job ended")),
        "{seen:?}"
    );
    assert!(unit.os.stop(&unit.name).is_err());
    assert!(unit.os.forget(&unit.name, None).is_err());
    assert_eq!(unit.os.names("").unwrap(), std::slice::from_ref(&unit.name));
    kill_process(job, Signal::KILL).unwrap();
}

#[test]
fn a_process_that_got_the_pid_of_a_command_seen_long_before_it_started_is_of_no_job() {
    let unit = Unit::new("reused");
    let (leader, _) = left_by_its_supervisor(&unit, &unit.spec(&["sleep", "60"]));
    let pid = leader.as_raw_pid().cast_unsigned();
    assert_eq!(unit.os.job_of_process(pid), Some(unit.name.clone()));

    let path = record_of(&unit);
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(record["command"]["pid"], pid);
    assert!(record["end"].is_null());
    let seen_at: jiff::Timestamp = record["command"]["at"].as_str().unwrap().parse().unwrap();
    let long_before = seen_at - jiff::SignedDuration::from_hours(1);
    record["command"]["at"] = long_before.to_string().into();
    std::fs::write(&path, record.to_string()).unwrap();
    let owner = unit.os.job_of_process(pid);
    kill_process(leader, Signal::KILL).unwrap();
    assert_eq!(owner, None);
}

#[test]
fn what_a_job_left_in_its_process_group_ends_with_it() {
    let unit = Unit::new("leftover");
    unit.start(&["sh", "-c", "sleep 300 & echo left-$!"]);
    assert_eq!(unit.ended().how, How::Exited { code: 0 });
    let output = std::fs::read_to_string(unit.output()).unwrap();
    let left: u32 = output
        .trim()
        .strip_prefix("left-")
        .unwrap()
        .parse()
        .unwrap();
    test_services::until("what the job left to end", || {
        os::Processes::process(&os::Ps::default(), left)
            .unwrap()
            .is_none_or(|listed| listed.ended)
    });
}

#[test]
fn a_record_holds_neither_the_command_nor_the_environment_of_its_job() {
    let unit = Unit::new("unsaid");
    let mut spec = unit.spec(&["sleep", "61.5"]);
    spec.env
        .insert(String::from("MADE_UP_TOKEN"), String::from("made-up-value"));
    spec.stop_timeout = Duration::from_secs(1);
    unit.os.start(&spec).unwrap();
    let mut folders = vec![unit.dir.path().to_owned()];
    let mut read = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for kept in ["61.5", "made-up-value"] {
                assert!(!text.contains(kept), "{kept} in {}", path.display());
            }
            read += 1;
        }
    }
    assert!(read >= 2, "the record and the log of the job were read");
}
