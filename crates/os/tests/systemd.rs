#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use os::{End, How, JobName, JobSpec, Memory, Observed, Os, Systemd};

const DEADLINE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(100);

fn random_hex() -> String {
    let mut bytes = [0u8; 4];
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut bytes)
        .unwrap();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

struct Unit {
    os: Systemd,
    name: JobName,
    dir: tempfile::TempDir,
}

impl Unit {
    fn new(what: &str) -> Unit {
        Unit::named(format!("wf-test-{}-{what}", random_hex()))
    }

    fn named(name: String) -> Unit {
        Unit {
            os: Systemd::new(),
            name: JobName::new(name).unwrap(),
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn spec(&self, command: &[&str]) -> JobSpec {
        JobSpec {
            name: self.name.clone(),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            dir: self.dir.path().to_path_buf(),
            env: BTreeMap::new(),
            output: self.output(),
            memory_max: None,
            memory_needed: None,
            memory_earlier_peak: None,
            launched_at: jiff::Timestamp::UNIX_EPOCH,
            slots: Vec::new(),
            stop_timeout: Duration::from_secs(5),
            time_limit: None,
        }
    }

    fn output(&self) -> std::path::PathBuf {
        self.dir.path().join("job.out")
    }

    fn start(&self, command: &[&str]) {
        self.os.start(&self.spec(command)).unwrap();
    }

    fn observe(&self) -> Observed {
        self.os.observe(&self.name)
    }

    fn until(&self, wanted: impl Fn(&Observed) -> bool) -> Observed {
        until(&self.os, &self.name, wanted)
    }

    fn ended(&self) -> End {
        match self.until(|seen| matches!(seen, Observed::Ended(_))) {
            Observed::Ended(end) => end,
            other => panic!("{}: not ended: {other:?}", self.name),
        }
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        let _ = self.os.stop(&self.name);
        let _ = self.os.forget(&self.name, None);
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on the real service manager measures its deadline on the clock"
)]
fn until(os: &Systemd, name: &JobName, wanted: impl Fn(&Observed) -> bool) -> Observed {
    let started = Instant::now();
    loop {
        let seen = os.observe(name);
        if wanted(&seen) {
            return seen;
        }
        if started.elapsed() > DEADLINE {
            panic!("{name}: still {seen:?} after {DEADLINE:?}");
        }
        std::thread::sleep(POLL);
    }
}

#[test]
fn true_ends_exited_0_and_stays_until_forgotten() {
    let unit = Unit::new("true");
    unit.start(&["true"]);
    let end = unit.ended();
    assert_eq!(end.how, How::Exited { code: 0 });
    assert!(end.ended_at.is_some(), "{end:?}");
    assert!(end.cpu_ns.is_some(), "{end:?}");
    assert_eq!(unit.observe(), Observed::Ended(end));
    unit.os.forget(&unit.name, None).unwrap();
    assert_eq!(unit.observe(), Observed::Absent);
}

#[test]
fn a_forgotten_job_that_takes_a_second_to_stop_is_gone_when_forget_returns() {
    let unit = Unit::new("slowstop");
    unit.start(&[
        "sh",
        "-c",
        "trap 'sleep 1; exit 0' TERM; echo trapped; while :; do sleep 0.1; done",
    ]);
    until_output(&unit, "trapped");
    unit.os.forget(&unit.name, None).unwrap();
    assert_eq!(unit.observe(), Observed::Absent);
}

#[test]
fn exit_3_is_exited_3() {
    let unit = Unit::new("exit3");
    unit.start(&["sh", "-c", "exit 3"]);
    assert_eq!(unit.ended().how, How::Exited { code: 3 });
}

#[test]
fn a_job_past_its_time_limit_is_stopped_by_systemd_and_reads_as_timed_out() {
    let unit = Unit::new("limit");
    let mut spec = unit.spec(&["sleep", "30"]);
    spec.time_limit = Some(Duration::from_secs(1));
    unit.os.start(&spec).unwrap();
    let end = unit.ended();
    assert!(end.timed_out, "{end:?}");
}

#[test]
fn a_job_that_exits_inside_its_limit_did_not_time_out() {
    let unit = Unit::new("inside");
    let mut spec = unit.spec(&["true"]);
    spec.time_limit = Some(Duration::from_secs(30));
    unit.os.start(&spec).unwrap();
    let end = unit.ended();
    assert_eq!((end.how, end.timed_out), (How::Exited { code: 0 }, false));
}

#[test]
fn sleep_runs_with_a_pid_until_stopped() {
    let unit = Unit::new("sleep");
    let mut spec = unit.spec(&["sleep", "30"]);
    spec.memory_max = Some(64 * 1024 * 1024);
    unit.os.start(&spec).unwrap();
    let running = unit.until(|seen| matches!(seen, Observed::Running { .. }));
    assert!(matches!(running, Observed::Running { pid } if pid > 0));
    unit.os.stop(&unit.name).unwrap();
    let after = unit.until(|seen| {
        !matches!(
            seen,
            Observed::Running { .. } | Observed::Starting | Observed::Unknown { .. }
        )
    });
    assert!(
        matches!(after, Observed::Absent | Observed::Ended(_)),
        "{after:?}"
    );
}

#[test]
fn a_shell_that_kills_itself_is_signaled_9_so_dollars_reach_it() {
    let unit = Unit::new("kill9");
    unit.start(&["sh", "-c", "kill -9 $$"]);
    assert_eq!(unit.ended().how, How::Signaled { signal: 9 });
}

#[test]
fn a_name_never_started_is_absent() {
    let unit = Unit::new("never");
    assert_eq!(unit.observe(), Observed::Absent);
    unit.os.forget(&unit.name, None).unwrap();
    unit.os.stop(&unit.name).unwrap();
}

#[test]
fn output_lands_in_the_file_both_streams() {
    let unit = Unit::new("output");
    unit.start(&["sh", "-c", "echo to-stdout; echo to-stderr >&2"]);
    unit.ended();
    let written = std::fs::read_to_string(unit.output()).unwrap();
    assert!(written.contains("to-stdout"), "{written}");
    assert!(written.contains("to-stderr"), "{written}");
}

#[test]
fn env_reaches_the_job_and_dir_is_its_working_directory() {
    let unit = Unit::new("env");
    let mut spec = unit.spec(&["sh", "-c", "echo \"value=$WF_TEST_VALUE\"; pwd"]);
    spec.env
        .insert(String::from("WF_TEST_VALUE"), String::from("a b $HOME"));
    unit.os.start(&spec).unwrap();
    assert_eq!(unit.ended().how, How::Exited { code: 0 });
    let written = std::fs::read_to_string(unit.output()).unwrap();
    let dir = unit.dir.path().canonicalize().unwrap();
    assert_eq!(
        written,
        format!("value=a b $HOME\n{}\n", dir.display()),
        "{written}"
    );
}

#[test]
fn names_finds_running_and_kept_jobs_by_prefix_only() {
    let prefix = format!("wf-test-{}-", random_hex());
    let running = Unit::named(format!("{prefix}running"));
    let kept = Unit::named(format!("{prefix}kept"));
    let other = Unit::new("other");
    running.start(&["sleep", "30"]);
    kept.start(&["true"]);
    other.start(&["sleep", "30"]);
    kept.ended();
    running.until(|seen| matches!(seen, Observed::Running { .. }));
    let names = running.os.names(&prefix).unwrap();
    assert_eq!(names, vec![kept.name.clone(), running.name.clone()]);
    assert!(!names.contains(&other.name));
}

#[test]
fn an_empty_command_is_refused_before_systemd_is_asked() {
    let unit = Unit::new("empty");
    let refused = unit.os.start(&unit.spec(&[])).unwrap_err();
    assert!(matches!(refused, os::StartError::EmptyCommand(_)));
    assert!(!Path::new(&unit.output()).exists());
}

#[test]
fn a_job_that_ignores_its_stop_is_killed_at_the_timeout_without_a_core_dump() {
    let unit = Unit::new("ignoresterm");
    let mut spec = unit.spec(&["sh", "-c", "trap '' TERM; echo trapped; sleep 30"]);
    spec.stop_timeout = Duration::from_secs(1);
    unit.os.start(&spec).unwrap();
    unit.until(|seen| matches!(seen, Observed::Running { .. }));
    until_output(&unit, "trapped");
    unit.os.stop(&unit.name).unwrap();
    let after = unit.until(|seen| {
        !matches!(
            seen,
            Observed::Running { .. } | Observed::Starting | Observed::Unknown { .. }
        )
    });
    match after {
        Observed::Absent => {}
        Observed::Ended(end) => assert_eq!(end.how, How::Signaled { signal: 9 }),
        other => panic!("{other:?}"),
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on a real process measures its deadline on the clock"
)]
fn until_output(unit: &Unit, wanted: &str) {
    let started = Instant::now();
    while !std::fs::read_to_string(unit.output())
        .unwrap_or_default()
        .contains(wanted)
    {
        assert!(started.elapsed() < DEADLINE, "{wanted} never written");
        std::thread::sleep(POLL);
    }
}

#[test]
fn a_running_job_holds_memory_and_one_never_started_holds_an_unknown_amount() {
    let unit = Unit::new("held");
    unit.start(&["sleep", "30"]);
    unit.until(|seen| matches!(seen, Observed::Running { .. }));
    let held = unit.os.memory_held(&unit.name);
    assert!(
        matches!(held, Memory::Known { bytes } if bytes > 0),
        "{held:?}"
    );
    let never = Unit::new("neverheld");
    assert!(
        matches!(never.os.memory_held(&never.name), Memory::Unknown { .. }),
        "a job the OS does not have holds an unknown amount, never zero"
    );
}

#[test]
fn the_machine_has_some_memory_available() {
    let available = Systemd::new().memory_available();
    assert!(
        matches!(available, Memory::Known { bytes } if bytes > 0),
        "{available:?}"
    );
    let missing = Systemd::new()
        .with_meminfo("/nonexistent/meminfo")
        .memory_available();
    assert!(matches!(missing, Memory::Unknown { .. }), "{missing:?}");
}

fn still_running(pid: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit(')')
            .next()
            .is_some_and(|rest| !rest.trim_start().starts_with('Z'))
    })
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on a real process measures its deadline on the clock"
)]
#[test]
fn a_stop_ends_every_process_the_job_started() {
    let unit = Unit::new("group");
    let pid_file = unit.dir.path().join("child.pid");
    let script = format!(
        "setsid sleep 120 & echo $! > {}; sleep 120",
        pid_file.display()
    );
    unit.start(&["sh", "-c", &script]);
    unit.until(|seen| matches!(seen, Observed::Running { .. }));
    let started = Instant::now();
    while std::fs::read_to_string(&pid_file)
        .unwrap_or_default()
        .trim()
        .is_empty()
    {
        assert!(
            started.elapsed() < DEADLINE,
            "the job never wrote its child"
        );
        std::thread::sleep(POLL);
    }
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    let pid = pid.trim();
    assert!(still_running(pid));
    unit.os.stop(&unit.name).unwrap();
    let stopped = Instant::now();
    while still_running(pid) {
        assert!(
            stopped.elapsed() < DEADLINE,
            "the job's child {pid}, in a session of its own, outlived the stop"
        );
        std::thread::sleep(POLL);
    }
}

fn systemd_run_no_block(unit: &str, properties: &[&str], command: &[&str]) {
    let mut args = vec!["--user", "--unit", unit, "--quiet", "--no-block"];
    for property in properties {
        args.extend(["-p", property]);
    }
    args.push("--");
    args.extend(command);
    let ran = std::process::Command::new("systemd-run")
        .args(&args)
        .output()
        .unwrap();
    assert!(ran.status.success(), "systemd-run {args:?}: {ran:?}");
}

#[test]
fn a_job_whose_start_waits_behind_another_unit_is_not_started_never_unknown_or_ended() {
    let ahead = Unit::new("ahead");
    let queued = Unit::new("queued");
    let ahead_unit = ahead.name.systemd_unit();
    systemd_run_no_block(
        ahead.name.as_str(),
        &["Type=oneshot", "RemainAfterExit=yes"],
        &["sleep", "3"],
    );
    ahead.until(|seen| *seen == Observed::Starting);
    systemd_run_no_block(
        queued.name.as_str(),
        &[&format!("After={ahead_unit}"), "RemainAfterExit=yes"],
        &["sleep", "30"],
    );
    assert_eq!(queued.observe(), Observed::NotStarted);
    queued.until(|seen| matches!(seen, Observed::Running { .. }));
}

#[test]
fn forget_waits_out_a_stop_timeout_longer_than_the_call_limit_and_leaves_nothing_loaded() {
    let unit = Unit::new("outlasts");
    let mut spec = unit.spec(&["sh", "-c", "trap '' TERM; echo trapped; sleep 60"]);
    spec.stop_timeout = os::DEFAULT_LIMIT + Duration::from_secs(2);
    unit.os.start(&spec).unwrap();
    until_output(&unit, "trapped");
    unit.os.forget(&unit.name, Some(spec.stop_timeout)).unwrap();
    assert_eq!(unit.observe(), Observed::Absent);
}

#[test]
fn forget_with_no_stop_timeout_given_waits_out_the_one_systemd_has() {
    let unit = Unit::new("outlastsorphan");
    let mut spec = unit.spec(&["sh", "-c", "trap '' TERM; echo trapped; sleep 60"]);
    spec.stop_timeout = os::DEFAULT_LIMIT + Duration::from_secs(2);
    unit.os.start(&spec).unwrap();
    until_output(&unit, "trapped");
    unit.os.forget(&unit.name, None).unwrap();
    assert_eq!(unit.observe(), Observed::Absent);
}
