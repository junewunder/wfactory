#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use os::{JobName, JobSpec, Memory, Observed, Os, StartError, Systemd};

const LIMIT: Duration = Duration::from_millis(300);

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn name() -> JobName {
    JobName::new("wf-test-limits-never-started").unwrap()
}

#[expect(
    clippy::disallowed_methods,
    reason = "the test measures that a call came back within its limit"
)]
fn timed<T>(work: impl FnOnce() -> T) -> (T, Duration) {
    let started = Instant::now();
    let value = work();
    (value, started.elapsed())
}

fn a_hanging_systemctl_is_unknown_within_the_limit_and_never_absent() {
    let dir = tempfile::tempdir().unwrap();
    let hang = script(dir.path(), "systemctl", "exec sleep 60");
    let os = Systemd::new().with_systemctl(&hang).with_limit(LIMIT);
    let (seen, took) = timed(|| os.observe(&name()));
    assert!(
        matches!(&seen, Observed::Unknown { why } if why.contains("no answer")),
        "{seen:?}"
    );
    assert!(took < Duration::from_secs(3), "{took:?}");
    let (stopped, took) = timed(|| os.stop(&name()));
    assert!(stopped.is_err());
    assert!(took < Duration::from_secs(3), "{took:?}");
    assert!(os.forget(&name()).is_err());
    assert!(os.names("wf-test-limits-").is_err());
    let (held, took) = timed(|| os.memory_held(&name()));
    assert!(matches!(held, Memory::Unknown { .. }), "{held:?}");
    assert!(took < Duration::from_secs(3), "{took:?}");
}

fn a_meminfo_that_never_answers_is_unknown_within_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("meminfo");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let os = Systemd::new().with_meminfo(&fifo).with_limit(LIMIT);
    let (available, took) = timed(|| os.memory_available());
    assert!(
        matches!(&available, Memory::Unknown { why } if why.contains("no answer")),
        "{available:?}"
    );
    assert!(took < Duration::from_secs(3), "{took:?}");
}

fn a_hanging_systemd_run_is_an_unreachable_start() {
    let dir = tempfile::tempdir().unwrap();
    let hang = script(dir.path(), "systemd-run", "exec sleep 60");
    let os = Systemd::new().with_systemd_run(&hang).with_limit(LIMIT);
    let spec = JobSpec {
        name: name(),
        command: vec![String::from("true")],
        dir: dir.path().to_path_buf(),
        env: BTreeMap::new(),
        output: dir.path().join("out"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(1),
    };
    let (refused, took) = timed(|| os.start(&spec));
    assert!(
        matches!(refused, Err(StartError::Unreachable(_))),
        "{refused:?}"
    );
    assert!(took < Duration::from_secs(3), "{took:?}");
}

fn garbage_or_a_failing_systemctl_is_unknown() {
    let dir = tempfile::tempdir().unwrap();
    for (file, body) in [
        ("garbage", "echo 'the manager says hello'"),
        ("failing", "echo 'Failed to connect to bus' >&2; exit 1"),
        ("empty", "exit 0"),
    ] {
        let program = script(dir.path(), file, body);
        let os = Systemd::new().with_systemctl(&program).with_limit(LIMIT);
        let seen = os.observe(&name());
        assert!(matches!(seen, Observed::Unknown { .. }), "{file}: {seen:?}");
    }
}

fn a_missing_systemctl_is_unknown() {
    let os = Systemd::new().with_systemctl("/nonexistent/systemctl");
    assert!(matches!(os.observe(&name()), Observed::Unknown { .. }));
    assert!(os.names("wf-").is_err());
}

#[test]
fn every_call_has_a_time_limit_and_a_bad_answer_is_never_absent() {
    a_hanging_systemctl_is_unknown_within_the_limit_and_never_absent();
    a_hanging_systemd_run_is_an_unreachable_start();
    garbage_or_a_failing_systemctl_is_unknown();
    a_missing_systemctl_is_unknown();
    a_meminfo_that_never_answers_is_unknown_within_the_limit();
}
