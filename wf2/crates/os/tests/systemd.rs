#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use os::{End, How, JobName, JobSpec, Observed, Os, Systemd};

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
            stop_timeout: Duration::from_secs(5),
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
        let _ = self.os.forget(&self.name);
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
    unit.os.forget(&unit.name).unwrap();
    unit.until(|seen| *seen == Observed::Absent);
}

#[test]
fn exit_3_is_exited_3() {
    let unit = Unit::new("exit3");
    unit.start(&["sh", "-c", "exit 3"]);
    assert_eq!(unit.ended().how, How::Exited { code: 3 });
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
    unit.os.forget(&unit.name).unwrap();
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
