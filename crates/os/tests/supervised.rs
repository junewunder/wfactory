#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use os::{
    Cores, Curve, EarlierPeak, How, InUse, JobName, JobSpec, MacPrograms, Memory, Observed, Os,
    Sandbox, StartError, Supervised,
};
use rustix::process::{Pid, Signal, getpgid, getsid, kill_process, kill_process_group};
use support::{Runner, until_output};
use test_services::command_in_world;

type Unit = support::Unit<Supervised>;

const STARTS_A_JOB_IN: &str = "WF_TEST_STARTS_A_JOB_IN";
const STARTS_IT_NAMED: &str = "WF_TEST_STARTS_A_JOB_NAMED";
const STARTS_IT_BY: &str = "WF_TEST_STARTS_A_JOB_BY";
const STARTS_THE_SCRIPT: &str = "WF_TEST_STARTS_THE_SCRIPT";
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
    let script = std::env::var(STARTS_THE_SCRIPT).unwrap_or_else(|_| String::from(COUNTS));
    let spec = JobSpec {
        dir: dir.clone().into(),
        output: Path::new(&dir).join("job.out"),
        ..promising(&unit, &["sh", "-c", &script])
    };
    unit.os.start(&spec).unwrap();
    println!("\n{STARTED}");
    std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
}

fn another_process_starting(unit: &Unit, by_the_program: &Path) -> Child {
    let test_program = std::env::args_os().next().unwrap();
    starting_a_job(
        command_in_world(test_program, unit.dir.path()),
        unit,
        by_the_program,
    )
    .spawn()
    .unwrap()
}

fn starting_a_job(mut starter: Command, unit: &Unit, by_the_program: &Path) -> Command {
    starter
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
        .process_group(0);
    starter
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

fn said_by_a_job_of_a_shell_that(does: &str, unit: &Unit, script: &str) -> String {
    let mut shell = command_in_world("sh", unit.dir.path());
    shell
        .args(["-c", &format!("{does}; exec \"$0\" \"$@\"")])
        .arg(std::env::args_os().next().unwrap())
        .env(STARTS_THE_SCRIPT, script);
    let starter = starting_a_job(shell, unit, Path::new(SUPERVISOR))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(starter.status.success(), "{starter:?}");
    assert_eq!(unit.ended().how, How::Exited { code: 0 });
    std::fs::read_to_string(unit.output()).unwrap()
}

#[test]
fn a_job_sees_six_variables_of_its_caller_and_no_other_nor_its_path() {
    let unit = Unit::new("clean");
    let sets = "export MADE_UP=of-the-caller LANG=made-up-language TMPDIR=/ordinary PATH=\"$PATH:/made-up/bin\"";
    let said = said_by_a_job_of_a_shell_that(sets, &unit, "exec env");
    let set_by_a_shell = ["PWD", "OLDPWD", "SHLVL", "_"];
    for line in said.lines() {
        let (name, _) = line.split_once('=').unwrap();
        assert!(
            os::FROM_THE_CALLER.contains(&name)
                || name == os::PATH
                || set_by_a_shell.contains(&name),
            "{name} reached the job: {said}"
        );
    }
    assert!(said.contains("LANG=made-up-language\n"), "{said}");
    assert!(said.contains("TMPDIR=/ordinary\n"), "{said}");
    assert!(!said.contains("/made-up/bin"), "{said}");
}

#[test]
fn a_job_can_make_temporary_files_after_the_session_that_started_it_ends() {
    let unit = Unit::new("outlives-session");
    let session = os::new_job_tmpdir().unwrap();
    let waits = test_services::wait_in_sh!(until "[ -f ended ]", "the session to end");
    let starter = command_in_world(std::env::args_os().next().unwrap(), unit.dir.path());
    let started = starting_a_job(starter, &unit, Path::new(SUPERVISOR))
        .env("TMPDIR", session.path())
        .env(
            STARTS_THE_SCRIPT,
            format!("{waits}; echo \"$TMPDIR\"; file=$(mktemp) && rm \"$file\""),
        )
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let private = session.path().to_owned();
    session.close().unwrap();
    std::fs::write(unit.dir.path().join("ended"), "").unwrap();
    let ended = unit.ended();
    let said = std::fs::read_to_string(unit.output()).unwrap();
    assert_ne!(
        Path::new(said.lines().next().unwrap()),
        private,
        "do not inherit a session's private TMPDIR"
    );
    assert_eq!(ended.how, How::Exited { code: 0 }, "{said}");
}

#[test]
fn a_job_started_with_256_open_files_may_open_10240_or_what_the_hard_limit_allows() {
    let unit = Unit::new("openfiles");
    let said = said_by_a_job_of_a_shell_that("ulimit -Sn 256", &unit, "ulimit -Sn; ulimit -Hn");
    let (soft, hard) = said.trim().split_once('\n').unwrap();
    let hard = hard.parse().unwrap_or(u64::MAX);
    assert_eq!(soft.parse(), Ok(hard.min(10240)), "{said}");
}

fn asking_for_a_tool_in(unit: &Unit, home: &Path, given: &Path) -> JobSpec {
    let path = format!("{}:/usr/bin:/bin", given.display());
    let mut spec = unit.spec(&["wf-test-tool"]);
    spec.env = [("HOME", home.display().to_string()), (os::PATH, path)]
        .map(|(name, value)| (name.to_owned(), value))
        .into();
    spec
}

#[test]
fn on_a_mac_a_tool_in_the_homes_cargo_folder_runs_unless_the_given_path_has_one() {
    let first = Unit::new("mactools");
    let dir = first.dir.path();
    let (home, given) = (dir.join("home"), dir.join("given"));
    let tools = home.join(".cargo/bin");
    let says = |folder: &Path, word: &str| {
        let script = format!("#!/bin/sh\necho {word}\n");
        os::write_program(folder.join("wf-test-tool"), script).unwrap();
    };
    says(&tools, "of-the-home");
    let mac = first.os.clone().on_a_mac_with(MacPrograms::default());
    let second = first.beside(format!("{}-again", first.name));
    for (unit, word) in [(&first, "of-the-home\n"), (&second, "of-the-path\n")] {
        let spec = asking_for_a_tool_in(unit, &home, &given);
        assert!(mac.path_for_a_job(&spec.env).added.contains(&tools));
        mac.start(&spec).unwrap();
        unit.ended();
        assert_eq!(std::fs::read_to_string(unit.output()).unwrap(), word);
        says(&given, "of-the-path");
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "tells what a job is given only on Linux"
)]
fn on_linux_no_folder_is_added_to_the_path_of_a_job() {
    let unit = Unit::new("linuxtools");
    let home = unit.dir.path().join("home");
    os::write_program(home.join(".cargo/bin/wf-test-tool"), "#!/bin/sh\n").unwrap();
    let spec = asking_for_a_tool_in(&unit, &home, &unit.dir.path().join("given"));
    let path = unit.os.path_for_a_job(&spec.env);
    assert_eq!(path, os::JobPath::as_given(&spec.env));
    let refused = unit.os.start(&spec).unwrap_err();
    assert_eq!(
        os::missing_program(&unit.os, &spec, &refused).as_deref(),
        Some("wf-test-tool")
    );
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
fn a_service_is_refused() {
    let unit = Unit::new("noservice");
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

fn fenced(unit: &Unit, command: &[&str]) -> JobSpec {
    let at = |folder: &str| {
        let folder = unit.dir.path().join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    };
    JobSpec {
        sandbox: Some(Sandbox {
            hidden: vec![at("home")],
            writable: vec![at("home/tree")],
            read_only: Vec::new(),
        }),
        ..unit.spec(command)
    }
}

fn assert_no_fence(unit: &Unit, os: &Supervised, spec: &JobSpec, says: &str) {
    let refused = os.start(spec).unwrap_err();
    assert!(
        matches!(&refused, StartError::SandboxRefused { message, .. } if message.contains(says)),
        "{refused:?}"
    );
    assert_eq!(unit.os.names("").unwrap(), []);
    assert!(!unit.output().exists());
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "a Mac has a fence of its own")]
fn on_linux_the_supervisor_refuses_a_fenced_job_and_starts_nothing() {
    let unit = Unit::new("nofence");
    assert_no_fence(&unit, &unit.os, &fenced(&unit, &["true"]), "behind a fence");
}

fn a_mac_whose_sandbox_exec(unit: &Unit, does: &str) -> Supervised {
    let sandbox_exec = unit.dir.path().join("sandbox-exec");
    os::write_program(&sandbox_exec, format!("#!/bin/sh\n{does}\n")).unwrap();
    unit.os.clone().on_a_mac_with(MacPrograms {
        sandbox_exec,
        ..MacPrograms::default()
    })
}

#[test]
fn on_a_mac_a_fenced_job_runs_behind_sandbox_exec_with_only_what_it_was_given_and_its_own_temporary_folder()
 {
    let unit = Unit::new("macfence");
    let mac = a_mac_whose_sandbox_exec(
        &unit,
        "[ \"$1\" = -p ] || exit 9; printf %s \"$2\" > \"${0%/*}/profile\"; shift 2; exec \"$@\"",
    );
    let mut spec = fenced(
        &unit,
        &["sh", "-c", "env; echo kept > \"$TMPDIR/file\" && echo made"],
    );
    spec.env = [("PASSED", "a value"), (os::PATH, "/usr/bin:/bin")]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .into();
    mac.start(&spec).unwrap();
    assert_eq!(unit.ended().how, How::Exited { code: 0 });
    let said = std::fs::read_to_string(unit.output()).unwrap();
    assert!(said.contains("PASSED=a value\n"), "{said}");
    assert!(said.contains("\nmade\n"), "{said}");
    let set_by_a_shell = ["PWD", "OLDPWD", "SHLVL", "_"];
    for (name, _) in said.lines().filter_map(|line| line.split_once('=')) {
        assert!(
            ["PASSED", os::PATH, "TMPDIR"].contains(&name) || set_by_a_shell.contains(&name),
            "{name} reached the job: {said}"
        );
    }
    let temporary = said
        .lines()
        .find_map(|line| line.strip_prefix("TMPDIR="))
        .unwrap();
    let profile = std::fs::read_to_string(unit.dir.path().join("profile")).unwrap();
    let real = unit.dir.path().canonicalize().unwrap();
    for (rule, path) in [
        ("deny", real.join("home")),
        ("allow", real.join("home/tree")),
        ("allow", PathBuf::from(temporary)),
    ] {
        let rule = format!(
            "({rule} file-read* file-map-executable process-exec* file-write* (subpath \"{}\"))",
            path.display()
        );
        assert!(profile.contains(&rule), "{rule} in {profile}");
    }
    for path in os::hidden_by_every_fence() {
        let path = path.canonicalize().unwrap();
        assert!(profile.contains(&format!("file-write* (subpath \"{}\")", path.display())));
    }
    unit.os.forget(&unit.name, None).unwrap();
    assert!(!Path::new(temporary).exists());
}

#[test]
fn on_a_mac_a_fence_that_cannot_be_written_or_a_promise_in_its_environment_starts_nothing() {
    let unit = Unit::new("badfence");
    let mac = a_mac_whose_sandbox_exec(&unit, "exit 65");
    let mut unresolved = fenced(&unit, &["true"]);
    let sandbox = unresolved.sandbox.as_mut().unwrap();
    sandbox.hidden.push(unit.dir.path().join("gone"));
    assert_no_fence(&unit, &mac, &unresolved, "cannot resolve");
    let mut promises = fenced(&unit, &["true"]);
    promises
        .env
        .insert(os::SLOTS_ENV.to_owned(), String::from("heavy"));
    assert_no_fence(&unit, &mac, &promises, os::SLOTS_ENV);
    let absent = unit.os.clone().on_a_mac_with(MacPrograms {
        sandbox_exec: "/nonexistent/sandbox-exec".into(),
        ..MacPrograms::default()
    });
    let refused = absent.start(&fenced(&unit, &["true"])).unwrap_err();
    assert!(
        matches!(&refused, StartError::SandboxRefused { message, .. } if message.contains("/nonexistent/sandbox-exec")),
        "{refused:?}"
    );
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
    std::fs::remove_file(&stalling.asked).unwrap();
}

#[test]
fn a_job_holds_what_it_promised_while_it_runs_and_while_it_is_stopped_and_nothing_once_it_ended() {
    let unit = Unit::new("promises");
    let ignores_term = "trap '' TERM; echo trapped; exec sleep 60";
    let mut spec = promising(&unit, &["sh", "-c", ignores_term]);
    spec.stop_timeout = Duration::from_secs(60);
    unit.os.start(&spec).unwrap();
    until_output(&unit, "trapped");
    let job = pid_of(&unit.observe());
    test_services::until("what the job holds to be read", || {
        unit.os.memory_held(&unit.name).known() > Some(0)
    });
    let assert_holds = || {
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
        let now = held.held.known().unwrap();
        assert!(now > 0 && held.peak.unwrap().bytes >= now, "{held:?}");
    };
    assert_holds();

    unit.os.stop(&unit.name).unwrap();
    let record = record_of(&unit);
    test_services::until("the job to be stopping", || {
        std::fs::read_to_string(&record)
            .unwrap()
            .contains("stopping")
    });
    assert_holds();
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
    unit.os.start(&promising(&unit, &command)).unwrap();
    let job = killed_supervisor_of(&unit);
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
        promised
            .iter()
            .any(|promised| promised.name == unit.name && promised.held.known().is_none())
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
    folder_in(unit.dir.path(), unit).join("record.json")
}

fn killed_supervisor_of(unit: &Unit) -> Pid {
    let job = pid_of(&unit.until(|seen| !matches!(seen, Observed::Starting)));
    let supervisor = os::Processes::process(&os::Ps::default(), raw(job))
        .unwrap()
        .unwrap()
        .parent;
    kill_process(
        Pid::from_raw(supervisor.cast_signed()).unwrap(),
        Signal::KILL,
    )
    .unwrap();
    test_services::until("the supervisor to be gone", || !runs(supervisor));
    job
}

fn raw(pid: Pid) -> u32 {
    pid.as_raw_pid().cast_unsigned()
}

fn is_lost(seen: &Observed) -> bool {
    matches!(seen, Observed::Lost { why } if why.contains("nobody saw how it ended"))
}

#[test]
fn a_job_whose_supervisor_was_killed_runs_on_and_a_stop_ends_all_of_it() {
    let unit = Unit::new("orphan");
    let left = started_leaving_two(&unit, "sleep 300");
    let job = killed_supervisor_of(&unit);
    assert_eq!(pid_of(&unit.observe()), job);
    assert_eq!(unit.os.names("").unwrap(), std::slice::from_ref(&unit.name));

    unit.os.stop(&unit.name).unwrap();
    let seen = unit.until(|seen| !matches!(seen, Observed::Running { .. }));
    assert!(is_lost(&seen), "{seen:?}");
    assert!(!runs(raw(job)));
    assert!(!left.iter().any(|pid| runs(*pid)), "{left:?}");
    unit.os.forget(&unit.name, None).unwrap();
    assert_eq!(unit.observe(), Observed::Absent);
}

#[test]
fn an_orphan_that_ignores_its_stop_is_killed_at_the_timeout_the_job_was_started_with() {
    let unit = Unit::new("orphanignores");
    let script = "trap '' TERM; echo trapped; while :; do sleep 0.1; done";
    let spec = JobSpec {
        stop_timeout: Duration::from_secs(1),
        ..unit.spec(&["sh", "-c", script])
    };
    unit.os.start(&spec).unwrap();
    until_output(&unit, "trapped");
    let job = killed_supervisor_of(&unit);
    unit.os.forget(&unit.name, None).unwrap();
    assert!(!runs(raw(job)));
    assert_eq!(unit.observe(), Observed::Absent);
}

#[test]
fn what_an_orphan_holds_is_unknown_while_another_supervisor_ends_it_and_its_peak_is_kept() {
    let unit = Unit::new("orphanmemory");
    let ignores_term = "trap '' TERM; echo trapped; exec sleep 60";
    let spec = JobSpec {
        stop_timeout: Duration::from_secs(60),
        ..promising(&unit, &["sh", "-c", ignores_term])
    };
    unit.os.start(&spec).unwrap();
    until_output(&unit, "trapped");
    test_services::until("what the job holds to be read", || {
        unit.os.memory_held(&unit.name).known() > Some(0)
    });
    let job = killed_supervisor_of(&unit);
    unit.os.stop(&unit.name).unwrap();
    assert!(log_of(&unit).contains("take_over"), "{}", log_of(&unit));
    assert_eq!(pid_of(&unit.observe()), job);
    assert_eq!(unit.os.memory_held(&unit.name).known(), None);
    let promised = unit.os.promised().unwrap();
    assert!(
        matches!(promised.as_slice(), [held] if held.held.known().is_none()),
        "{promised:?}"
    );
    assert!(unit.os.held_peak(&unit.name).unwrap().bytes > 0);
    kill_process(job, Signal::KILL).unwrap();
    let seen = unit.until(|seen| !matches!(seen, Observed::Running { .. }));
    assert!(is_lost(&seen), "{seen:?}");
}

#[test]
fn a_job_that_ended_after_its_supervisor_was_killed_is_lost_and_forget_ends_what_it_left() {
    let unit = Unit::new("bothgone");
    let left = started_leaving_two(&unit, "sleep 300");
    let job = killed_supervisor_of(&unit);
    kill_process(job, Signal::KILL).unwrap();
    let seen = unit.until(|seen| !matches!(seen, Observed::Running { .. }));
    assert!(is_lost(&seen), "{seen:?}");
    assert!(left.iter().all(|pid| runs(*pid)), "{left:?}");
    unit.os.forget(&unit.name, None).unwrap();
    assert!(!left.iter().any(|pid| runs(*pid)), "{left:?}");
    assert_eq!(unit.os.names("").unwrap(), []);
}

fn folder_in(world: &Path, unit: &Unit) -> PathBuf {
    world.join("supervised-jobs").join(unit.name.as_str())
}

fn change_record(world: &Path, unit: &Unit, change: impl FnOnce(&mut serde_json::Value)) {
    let path = folder_in(world, unit).join("record.json");
    let mut record = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    change(&mut record);
    std::fs::write(&path, record.to_string()).unwrap();
}

#[test]
fn a_start_clears_the_records_of_an_earlier_boot_and_may_take_the_name_of_one() {
    let ended = Unit::new("earlier");
    let runs_on = ended.beside(format!("{}-runs", ended.name));
    let other = ended.beside(format!("{}-other", ended.name));
    ended.start(&["true"]);
    other.start(&["true"]);
    runs_on.start(&["sleep", "300"]);
    for unit in [&ended, &other] {
        unit.ended();
        change_record(ended.dir.path(), unit, |record| {
            record["boot"] = "an-earlier-boot".into()
        });
        assert_eq!(unit.observe(), Observed::Absent);
    }
    ended.start(&["sh", "-c", "exit 3"]);
    assert_eq!(ended.ended().how, How::Exited { code: 3 });
    assert!(!folder_in(ended.dir.path(), &other).exists());
    pid_of(&runs_on.observe());
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads from /proc when a process started"
)]
fn a_process_that_got_the_pid_of_a_command_is_of_no_job_wherever_the_clock_was_set() {
    let unit = Unit::new("reused");
    unit.start(&["sleep", "60"]);
    let leader = killed_supervisor_of(&unit);
    let pid = raw(leader);
    assert_eq!(unit.os.job_of_process(pid), Some(unit.name.clone()));

    let mut read = Vec::new();
    for hours in [-1, 2] {
        change_record(unit.dir.path(), &unit, |record| {
            assert_eq!(record["command"]["pid"], pid);
            let at: jiff::Timestamp = record["command"]["at"].as_str().unwrap().parse().unwrap();
            let after_the_clock_was_set = at + jiff::SignedDuration::from_hours(hours);
            record["command"]["at"] = after_the_clock_was_set.to_string().into();
        });
        let changes_start = |by: i64| {
            change_record(unit.dir.path(), &unit, |record| {
                let started = &mut record["command"]["started"]["at_tick"];
                *started = (started.as_i64().unwrap() + by).into();
            });
        };
        let own = unit.os.job_of_process(pid);
        changes_start(-1);
        read.push((own, unit.os.job_of_process(pid), unit.observe()));
        changes_start(1);
    }
    kill_process(leader, Signal::KILL).unwrap();
    for (own, of_another_program, seen) in read {
        assert_eq!(own, Some(unit.name.clone()));
        assert_eq!(of_another_program, None);
        assert!(is_lost(&seen), "{seen:?}");
    }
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

fn runs(pid: u32) -> bool {
    os::Processes::process(&os::Ps::default(), pid)
        .unwrap()
        .is_some_and(|listed| !listed.ended)
}

fn pids_said(unit: &Unit, how_many: usize) -> Vec<u32> {
    let said = || {
        let output = std::fs::read_to_string(unit.output()).unwrap_or_default();
        let pids = output.lines().filter_map(|line| line.strip_prefix("left-"));
        pids.map(|pid| pid.parse().unwrap()).collect::<Vec<u32>>()
    };
    test_services::until("the job to say what it left", || said().len() == how_many);
    said()
}

fn log_of(unit: &Unit) -> String {
    let jobs = unit.dir.path().join("supervised-jobs");
    std::fs::read_to_string(jobs.join(unit.name.as_str()).join("supervisor.log")).unwrap()
}

const IN_A_NEW_SESSION: &str = if cfg!(target_os = "linux") {
    "setsid"
} else {
    "perl -MPOSIX -e 'setsid; exec @ARGV'"
};
const LEAVES_TWO: &str = "sh -c 'sleep 300 & echo left-$!; echo left-$$; exec sleep 300'";
const WAITS_FOR_BOTH: &str =
    test_services::wait_in_sh!(until "[ $(grep -c left- job.out) = 2 ]", "both to say their pids");

fn started_leaving_two(unit: &Unit, then: &str) -> Vec<u32> {
    let script = format!("({IN_A_NEW_SESSION} {LEAVES_TWO} &); {WAITS_FOR_BOTH}; {then}");
    unit.start(&["sh", "-c", &script]);
    pids_said(unit, 2)
}

#[test]
fn what_left_the_process_group_and_lost_its_parent_is_gone_once_a_stopped_job_ended() {
    let unit = Unit::new("escapedstop");
    let left = started_leaving_two(&unit, "sleep 300");
    assert!(left.iter().all(|pid| runs(*pid)), "{left:?}");
    unit.os.stop(&unit.name).unwrap();
    assert_eq!(unit.ended().how, How::Signaled { signal: 15 });
    assert!(!left.iter().any(|pid| runs(*pid)), "{left:?}");
}

#[test]
fn what_left_the_process_group_and_lost_its_parent_is_gone_once_a_job_ended_by_itself() {
    let unit = Unit::new("escapedend");
    let left = started_leaving_two(&unit, "exit 3");
    assert_eq!(unit.ended().how, How::Exited { code: 3 });
    assert!(!left.iter().any(|pid| runs(*pid)), "{left:?}");
}

#[test]
fn a_child_that_ignores_its_stop_is_killed_at_the_timeout_and_the_job_reads_as_stopped() {
    let unit = Unit::new("escapedignores");
    let ignores = "trap \"\" TERM; echo left-$$; while :; do sleep 0.1; done";
    let script = format!("({IN_A_NEW_SESSION} sh -c '{ignores}' &); exec sleep 300");
    let spec = JobSpec {
        stop_timeout: Duration::from_secs(2),
        ..unit.spec(&["sh", "-c", &script])
    };
    unit.os.start(&spec).unwrap();
    let left = pids_said(&unit, 1)[0];
    unit.os.stop(&unit.name).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    assert!(runs(left), "it has its stop timeout to end by itself");
    let end = unit.ended();
    assert_eq!(
        (end.how, end.timed_out),
        (How::Signaled { signal: 15 }, false)
    );
    assert!(!runs(left));
    let log = log_of(&unit);
    assert!(log.contains("running --> stopping: stop"), "{log}");
    assert!(!log.contains("outlived"), "{log}");
}

fn started_one_inside_another(then: &str) -> (Unit, Unit, Vec<u32>) {
    let outer = Unit::new("outer");
    let inner = outer.beside(format!("{}-inner", outer.name));
    let script = format!(
        "\"$0\" --exact a_process_made_only_to_start_a_job_for_the_test_that_kills_it --nocapture > started.out 2>&1; {then}"
    );
    let program = std::env::args().next().unwrap();
    let mut spec = outer.spec(&["sh", "-c", &script, &program]);
    let leaves_one = format!(
        "({IN_A_NEW_SESSION} sh -c 'echo left-$$; exec sleep 300' &); echo left-$$; exec sleep 300"
    );
    for (name, value) in [
        (STARTS_A_JOB_IN, outer.dir.path().to_str().unwrap()),
        (STARTS_IT_NAMED, inner.name.as_str()),
        (STARTS_IT_BY, SUPERVISOR),
        (STARTS_THE_SCRIPT, leaves_one.as_str()),
    ] {
        spec.env.insert(name.to_owned(), value.to_owned());
    }
    outer.os.start(&spec).unwrap();
    let of_the_inner = pids_said(&outer, 2);
    (outer, inner, of_the_inner)
}

fn a_job_started_inside_goes_on_after(end: impl Fn(&Unit), then: &str) {
    let (outer, inner, of_the_inner) = started_one_inside_another(then);
    end(&outer);
    assert!(
        matches!(inner.observe(), Observed::Running { .. }),
        "{:?}",
        inner.observe()
    );
    assert!(
        of_the_inner.iter().all(|pid| runs(*pid)),
        "{of_the_inner:?}"
    );
    inner.os.stop(&inner.name).unwrap();
    inner.ended();
    assert!(!of_the_inner.iter().any(|pid| runs(*pid)));
}

#[test]
fn a_job_started_from_inside_a_job_goes_on_after_that_job_is_stopped() {
    a_job_started_inside_goes_on_after(
        |outer| {
            outer.os.stop(&outer.name).unwrap();
            outer.ended();
        },
        "sleep 300",
    );
}

#[test]
fn a_job_started_from_inside_a_job_goes_on_after_that_job_was_stopped_without_its_supervisor() {
    a_job_started_inside_goes_on_after(
        |outer| {
            killed_supervisor_of(outer);
            outer.os.stop(&outer.name).unwrap();
            let seen = outer.until(|seen| !matches!(seen, Observed::Running { .. }));
            assert!(is_lost(&seen), "{seen:?}");
        },
        "sleep 300",
    );
}

#[test]
fn what_an_orphan_inside_a_job_left_ends_with_it_though_the_clock_was_set_back_between_them() {
    let (outer, inner, of_the_inner) = started_one_inside_another("sleep 300");
    let job = killed_supervisor_of(&inner);
    kill_process(job, Signal::KILL).unwrap();
    let seen = inner.until(|seen| !matches!(seen, Observed::Running { .. }));
    assert!(is_lost(&seen), "{seen:?}");
    let given = folder_in(outer.dir.path(), &inner).join("given-to-the-job");
    let dated_earlier = command_in_world("touch", outer.dir.path())
        .args(["-d", "2026-12-01T00:00:00Z"])
        .arg(given)
        .status()
        .unwrap();
    assert!(dated_earlier.success());
    assert!(of_the_inner.iter().any(|pid| runs(*pid)));
    inner.os.forget(&inner.name, None).unwrap();
    assert!(!of_the_inner.iter().any(|pid| runs(*pid)));
    pid_of(&outer.observe());
}

#[test]
fn a_job_started_from_inside_a_job_goes_on_after_that_job_ended_by_itself() {
    a_job_started_inside_goes_on_after(
        |outer| {
            outer.ended();
        },
        "exit 0",
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads the files a process holds open from /proc"
)]
fn what_closed_the_jobs_file_and_lost_its_parent_after_a_look_saw_it_is_gone_too() {
    let unit = Unit::new("escapedseen");
    let closes_the_file = "for file in /proc/$$/fd/*; do case $(readlink $file) in *given-to-the-job) eval \"exec ${file##*/}<&-\";; esac; done";
    let looks_come_meanwhile = "sleep 3";
    let script = format!(
        "{closes_the_file}; setsid sh -c 'echo left-$$; exec sleep 300' & {looks_come_meanwhile}"
    );
    unit.start(&["bash", "-c", &script]);
    let left = pids_said(&unit, 1)[0];
    let holds_the_file = std::fs::read_dir(format!("/proc/{left}/fd"))
        .unwrap()
        .filter_map(|fd| std::fs::read_link(fd.unwrap().path()).ok())
        .any(|file| file.ends_with("given-to-the-job"));
    assert!(!holds_the_file);
    assert_eq!(unit.ended().how, How::Exited { code: 0 });
    assert!(!runs(left));
}

#[test]
fn what_a_daemon_leaves_by_forking_while_the_job_ends_is_gone_too() {
    let units = [10, 20, 30, 40].map(|after_ms| {
        let unit = Unit::new(&format!("forksat{after_ms}"));
        let script = format!(
            "{IN_A_NEW_SESSION} sh -c 'sleep 0.0{after_ms}; sleep 300 & echo left-$!; exit' &"
        );
        unit.start(&["sh", "-c", &script]);
        unit
    });
    for unit in units {
        assert_eq!(unit.ended().how, How::Exited { code: 0 });
        let output = std::fs::read_to_string(unit.output()).unwrap();
        for left in output.lines().filter_map(|line| line.strip_prefix("left-")) {
            assert!(!runs(left.parse().unwrap()), "{}: {left}", unit.name);
        }
    }
}

const HOLDS_60_MIB: &str = "dd if=/dev/zero bs=62914560 count=1 2>/dev/null";
const HELD: u64 = 60 << 20;

#[test]
fn a_job_whose_children_pass_its_cap_only_together_is_out_of_memory_and_said_so_before_the_kill() {
    let unit = Unit::new("overcap");
    let record = format!("supervised-jobs/{}/record.json", unit.name);
    let shell = format!(
        "trap 'cat {record}; exit 0' TERM; {HOLDS_60_MIB} | sleep 60 & {HOLDS_60_MIB} | sleep 60 & wait; wait"
    );
    let cap = HELD + HELD / 2;
    let spec = JobSpec {
        memory_max: Some(cap),
        ..unit.spec(&["sh", "-c", &shell])
    };
    unit.os.start(&spec).unwrap();
    let end = unit.ended();
    assert_eq!((end.how, end.timed_out), (How::OutOfMemory, false));
    assert!(end.memory_peak.unwrap() > cap, "{end:?}");
    let when_told_to_stop = std::fs::read_to_string(unit.output()).unwrap();
    assert!(
        when_told_to_stop.contains(r#""state":"past_its_memory_cap""#),
        "{when_told_to_stop}"
    );
}

#[test]
fn a_job_below_its_cap_ends_by_itself_with_a_peak_near_what_it_held() {
    let unit = Unit::new("belowcap");
    let shell = format!(
        "{HOLDS_60_MIB} | {{ {}; }}; {}; exit 3",
        test_services::wait_in_sh!(until "[ -e let-go ]", "the word to let go"),
        test_services::wait_in_sh!(until "[ -e go ]", "the word to end"),
    );
    let spec = JobSpec {
        memory_max: Some(4 * HELD),
        ..unit.spec(&["sh", "-c", &shell])
    };
    unit.os.start(&spec).unwrap();
    let holds = |seen: &Observed, wanted: &dyn Fn(u64) -> bool| matches!(seen, Observed::Running { memory_in_use: Some(InUse { held: Some(held), .. }), .. } if wanted(*held));
    unit.until(|seen| holds(seen, &|held| held >= HELD));
    let held = unit.os.memory_held(&unit.name);
    assert!(
        matches!(held, Memory::Known { bytes } if bytes >= HELD),
        "{held:?}"
    );
    assert_eq!(unit.os.asleep(&unit.name), Some(Duration::ZERO));
    std::fs::write(unit.dir.path().join("let-go"), "").unwrap();
    unit.until(|seen| holds(seen, &|held| held < HELD));
    std::fs::write(unit.dir.path().join("go"), "").unwrap();
    let end = unit.ended();
    assert_eq!(
        (end.how, end.asleep),
        (How::Exited { code: 3 }, Some(Duration::ZERO))
    );
    let peak = end.memory_peak.unwrap();
    assert!((HELD..HELD * 3 / 2).contains(&peak), "{peak}");
    let held_peak = unit.os.held_peak(&unit.name).unwrap();
    assert_eq!((held_peak.bytes, held_peak.had_gap), (peak, false));
}

#[test]
fn on_a_mac_memory_and_cores_come_from_its_programs_unless_the_folder_holds_a_meminfo() {
    let dir = tempfile::tempdir().unwrap();
    let program = |name: &str, script: &str| {
        let path = dir.path().join(name);
        os::write_program(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        path
    };
    let mac = Supervised::apart_in(dir.path()).on_a_mac_with(MacPrograms {
        vm_stat: program(
            "vm_stat",
            "echo 'Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free: 5.\nPages inactive: 2.\nPages speculative: 1.'",
        ),
        sysctl: program(
            "sysctl",
            r#"case "$*" in
    "-n kern.memorystatus_vm_pressure_level") echo 2 ;;
    "-n hw.logicalcpu vm.loadavg") echo '10
{ 2.01 2.19 2.20 }' ;;
    *) exit 1 ;;
esac"#,
        ),
        ..MacPrograms::default()
    });
    assert_eq!(mac.memory_available(), Memory::Known { bytes: 8 * 16384 });
    assert_eq!(mac.memory_pressure(), Some(os::MemoryPressure::Warning));
    assert_eq!(
        mac.cores(),
        Cores::Known {
            count: 10,
            load_one_minute: 2.01
        }
    );
    let given = dir.path().join(os::MEMINFO_IN_ITS_FOLDER);
    std::fs::write(given, "MemAvailable: 7 kB\n").unwrap();
    assert_eq!(mac.memory_available(), Memory::Known { bytes: 7 * 1024 });
    assert_eq!(
        mac.memory_pressure(),
        None,
        "keep the Mac's pressure out of a supplied meminfo"
    );
}

const WATCHES_THE_PID_IT_IS_GIVEN: &str = concat!(
    "[ \"$3\" = -w ] || exec sleep 60\n",
    test_services::wait_in_sh!(until "! kill -0 \"$4\" 2>/dev/null", "the watched process to end")
);

fn a_mac_whose_caffeinate(unit: &Unit, does: &str) -> (Supervised, PathBuf) {
    let caffeinate = unit.dir.path().join("caffeinate");
    os::write_program(&caffeinate, format!("#!/bin/sh\n{does}\n")).unwrap();
    let mac = unit.os.clone().on_a_mac_with(MacPrograms {
        caffeinate: caffeinate.clone(),
        ..MacPrograms::default()
    });
    (mac, caffeinate)
}

fn arguments_of_each_that_runs(program: &Path) -> Vec<String> {
    let listed = os::Processes::list(&os::Ps::default()).unwrap();
    listed
        .iter()
        .filter(|listed| !listed.ended)
        .filter_map(|listed| listed.command.split_once(program.to_str().unwrap()))
        .map(|(_, arguments)| arguments.trim().to_owned())
        .collect()
}

fn parent_of(pid: Pid) -> u32 {
    let listed = os::Processes::process(&os::Ps::default(), raw(pid));
    listed.unwrap().unwrap().parent
}

#[test]
fn on_a_mac_a_job_with_a_limit_or_the_flag_keeps_it_awake_while_its_supervisor_runs_and_no_other_does()
 {
    for (time_limit, keeps_awake) in [
        (Some(Duration::from_secs(300)), false),
        (None, true),
        (None, false),
    ] {
        let unit = Unit::new("awake");
        let (mac, caffeinate) = a_mac_whose_caffeinate(&unit, WATCHES_THE_PID_IT_IS_GIVEN);
        let spec = JobSpec {
            time_limit,
            keeps_awake,
            ..unit.spec(&["sleep", "300"])
        };
        mac.start(&spec).unwrap();
        let supervisor = parent_of(pid_of(&unit.observe()));
        let running = arguments_of_each_that_runs(&caffeinate);
        if time_limit.is_none() && !keeps_awake {
            assert!(running.is_empty(), "{running:?}");
            continue;
        }
        assert_eq!(running, [format!("-i -s -w {supervisor}")]);
        unit.os.stop(&unit.name).unwrap();
        assert_eq!(unit.ended().how, How::Signaled { signal: 15 });
        test_services::until("caffeinate to end with the job", || {
            arguments_of_each_that_runs(&caffeinate).is_empty()
        });
    }
}

#[test]
fn a_supervisor_that_is_killed_leaves_nothing_that_keeps_the_mac_awake() {
    let unit = Unit::new("awakekilled");
    let (mac, caffeinate) = a_mac_whose_caffeinate(&unit, WATCHES_THE_PID_IT_IS_GIVEN);
    let spec = JobSpec {
        time_limit: Some(Duration::from_secs(300)),
        ..unit.spec(&["sleep", "300"])
    };
    mac.start(&spec).unwrap();
    assert_eq!(arguments_of_each_that_runs(&caffeinate).len(), 1);
    let job = killed_supervisor_of(&unit);
    test_services::until("caffeinate to end with the supervisor", || {
        arguments_of_each_that_runs(&caffeinate).is_empty()
    });
    assert_eq!(pid_of(&unit.observe()), job);
}

#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<String>>>);

struct Said<'a>(&'a mut String);

impl tracing::field::Visit for Said<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {field}={value:?}"));
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Logged {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut line = event.metadata().name().to_owned();
        event.record(&mut Said(&mut line));
        self.0.lock().unwrap().push(line);
    }
}

impl Logged {
    fn not_awake(&self) -> Vec<String> {
        let lines = self.0.lock().unwrap().clone();
        lines
            .into_iter()
            .filter(|line| line.starts_with(os::AWAKE_NOT_HELD_EVENT))
            .collect()
    }
}

fn starts_logged(os: &Supervised, spec: &JobSpec) -> Vec<String> {
    let logged = Logged::default();
    test_log::captured_by(logged.clone(), || os.start(spec)).unwrap();
    logged.not_awake()
}

fn ends_on_the_word(unit: &Unit) -> JobSpec {
    let script = format!(
        "{}; exit 3",
        test_services::wait_in_sh!(until "[ -e go ]", "the word to end")
    );
    JobSpec {
        time_limit: Some(Duration::from_secs(300)),
        ..unit.spec(&["sh", "-c", &script])
    }
}

fn say(unit: &Unit, word: &str) {
    std::fs::write(unit.dir.path().join(word), "").unwrap();
}

fn assert_said_once(unit: &Unit, logged: &Logged, why: &str) {
    let lines = logged.not_awake();
    let [line] = lines.as_slice() else {
        panic!("{lines:?}");
    };
    assert!(
        line.contains(unit.name.as_str()) && line.contains(why),
        "{line}"
    );
}

fn a_mac_whose_caffeinate_fails_on_the_word(unit: &Unit) -> Supervised {
    let word = unit.dir.path().join("fail");
    let waits = test_services::wait_in_sh!(until "[ -e \"$word\" ]", "the word to fail");
    let does = format!(
        "word='{}'\n{waits}\necho 'no assertion today' >&2; exit 1",
        word.display()
    );
    a_mac_whose_caffeinate(unit, &does).0
}

#[test]
fn a_job_whose_caffeinate_is_missing_or_fails_runs_to_its_end_and_the_log_says_why_once() {
    let missing = Unit::new("nocaffeinate");
    let (without, caffeinate) = a_mac_whose_caffeinate(&missing, "exit 0");
    std::fs::remove_file(caffeinate).unwrap();
    let at_once = Unit::new("badcaffeinate");
    let (fails, _) = a_mac_whose_caffeinate(&at_once, "echo 'no assertion today' >&2; exit 1");
    let late = Unit::new("latecaffeinate");
    let fails_late = a_mac_whose_caffeinate_fails_on_the_word(&late);
    for (unit, mac, why, said_by_start) in [
        (&missing, without, "cannot start", Some(1)),
        (&at_once, fails, "no assertion today", None),
        (&late, fails_late, "no assertion today", Some(0)),
    ] {
        let logged = Logged::default();
        test_log::captured_by(logged.clone(), || {
            mac.start(&ends_on_the_word(unit)).unwrap();
            if let Some(lines) = said_by_start {
                assert_eq!(logged.not_awake().len(), lines, "{:?}", logged.not_awake());
            }
            say(unit, "fail");
            test_services::until("the log to say why", || {
                assert!(matches!(mac.observe(&unit.name), Observed::Running { .. }));
                !logged.not_awake().is_empty()
            });
            say(unit, "go");
            assert_eq!(unit.ended().how, How::Exited { code: 3 });
            mac.forget(&unit.name, None).unwrap();
        });
        assert_said_once(unit, &logged, why);
    }
}

#[test]
fn a_caffeinate_that_failed_after_the_last_look_at_its_job_is_logged_when_the_job_is_forgotten() {
    let unit = Unit::new("unseencaffeinate");
    let mac = a_mac_whose_caffeinate_fails_on_the_word(&unit);
    mac.start(&ends_on_the_word(&unit)).unwrap();
    let kept = folder_in(unit.dir.path(), &unit).join("why-the-machine-may-sleep");
    say(&unit, "fail");
    test_services::until("the supervisor to see it fail", || kept.exists());
    let logged = Logged::default();
    test_log::captured_by(logged.clone(), || mac.forget(&unit.name, None)).unwrap();
    assert_said_once(&unit, &logged, "no assertion today");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "a Mac keeps itself awake for a job"
)]
fn on_linux_only_a_job_with_the_flag_logs_that_it_does_not_keep_the_machine_awake() {
    for (keeps_awake, lines) in [(true, 1), (false, 0)] {
        let unit = Unit::new("linuxawake");
        let spec = JobSpec {
            time_limit: Some(Duration::from_secs(300)),
            keeps_awake,
            ..unit.spec(&["true"])
        };
        let logged = starts_logged(&unit.os, &spec);
        assert_eq!(logged.len(), lines, "{logged:?}");
        assert_eq!(unit.ended().how, How::Exited { code: 0 });
    }
}
