#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use os::{
    ForgetError, HeldPeak, InUse, Installed, JobName, JobSpec, Memory, NoManager, Observed, Os,
    ReadLimits, Service, StartError, Systemd,
};

const LIMIT: Duration = Duration::from_millis(300);

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    os::write_program(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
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
    let (forgot, took) = timed(|| os.forget(&name(), None));
    assert!(
        matches!(forgot, Err(ForgetError::NoAnswer { .. })),
        "{forgot:?}"
    );
    assert!(took < Duration::from_secs(3), "{took:?}");
    let stop_timeout = Duration::from_secs(2);
    let (forgot, took) = timed(|| os.forget(&name(), Some(stop_timeout)));
    assert!(
        matches!(forgot, Err(ForgetError::NoAnswer { .. })),
        "{forgot:?}"
    );
    assert!(
        took >= stop_timeout,
        "forget waits out the job's own stop timeout, not just the call limit: {took:?}"
    );
    assert!(os.names("wf-test-limits-").is_err());
    let (answered, took) = timed(|| os.manager_answers());
    assert!(
        matches!(&answered, Err(NoManager::NoAnswer(error)) if error.why.contains("no answer")),
        "{answered:?}"
    );
    assert!(took < Duration::from_secs(3), "{took:?}");
    let (held, took) = timed(|| os.memory_held(&name()));
    assert!(matches!(held, Memory::Unknown { .. }), "{held:?}");
    assert!(took < Duration::from_secs(3), "{took:?}");
}

fn calls_to(systemctl: &str, call: impl FnOnce(&Systemd)) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("calls");
    let program = script(
        dir.path(),
        "systemctl",
        &format!(
            "cd '{}'\necho \"$*\" >> calls\n{systemctl}",
            dir.path().display()
        ),
    );
    let os = Systemd::new()
        .with_systemctl(&program)
        .with_limit(LIMIT)
        .with_read_limits(ReadLimits {
            first_try: LIMIT,
            second_try: Duration::from_secs(60),
        });
    call(&os);
    std::fs::read_to_string(calls).unwrap().lines().count()
}

#[test]
fn every_read_is_asked_once_more_after_no_answer_and_waits_longer_the_second_time() {
    type Reads = fn(&Systemd) -> bool;
    let reads: [(&str, &str, Reads); 7] = [
        ("observe", "LoadState=not-found", |os| {
            os.observe(&name()) == Observed::Absent
        }),
        ("names", "", |os| os.names("wf-").is_ok()),
        ("memory_held", "MemoryCurrent=4", |os| {
            os.memory_held(&name()) == Memory::Known { bytes: 4 }
        }),
        ("cpu_used", "CPUUsageNSec=4", |os| {
            os.cpu_used(&name()) == Ok(Some(Duration::from_nanos(4)))
        }),
        ("promised", "", |os| os.promised().is_ok()),
        ("manager_answers", "Version=259", |os| {
            os.manager_answers().is_ok()
        }),
        ("environment", "A=b", |os| {
            os.environment().is_ok_and(|env| env["A"] == "b")
        }),
    ];
    for (read, answer, answered) in reads {
        let calls = calls_to(
            &format!("[ $(wc -l < calls) -gt 1 ] || exec sleep 60\nsleep 0.5\necho '{answer}'"),
            |os| assert!(answered(os), "{read} outlasts a stall"),
        );
        assert_eq!(calls, 2, "{read}");
    }
}

#[test]
fn a_running_job_is_read_from_its_control_group_and_its_kept_peak_goes_when_it_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let group = dir.path().join("app.slice/wf-1.service");
    std::fs::create_dir_all(&group).unwrap();
    let stat = "anon 5\nfile 104\nkernel 3\nsock 1\ninactive_file 90\nactive_file 12\nslab_reclaimable 2\n";
    std::fs::write(group.join("memory.stat"), stat).unwrap();
    let shown = "Id=wf-1.service\nLoadState=loaded\nActiveState=active\nSubState=running\nMainPID=7\nMemoryCurrent=113\nMemoryPeak=200\nControlGroup=/app.slice/wf-1.service\nEnvironment=WF_MEMORY_NEEDED=9";
    let systemctl = script(
        dir.path(),
        "systemctl",
        &format!(
            "case \"$*\" in *\"LoadState,ActiveState wf-\"*) echo LoadState=not-found;; *) echo '{shown}';; esac"
        ),
    );
    let os = Systemd::new()
        .with_systemctl(&systemctl)
        .with_cgroups(dir.path())
        .admitting_apart_in(dir.path());
    let name = JobName::new("wf-1").unwrap();
    assert_eq!(
        os.observe(&name),
        Observed::Running {
            pid: 7,
            memory_in_use: Some(InUse {
                with_files: 113,
                held: Some(9),
            }),
        }
    );
    assert_eq!(os.memory_held(&name), Memory::Known { bytes: 9 });

    let peak = HeldPeak {
        bytes: 77,
        read_at: jiff::Timestamp::from_second(1_800_000_000).unwrap(),
        had_gap: false,
    };
    assert_eq!(os.held_peak(&name), None);
    let another_factorys = Systemd::new().admitting_apart_in(dir.path());
    for had_gap in [false, true] {
        let peak = HeldPeak { had_gap, ..peak };
        os.keep_held_peak(&name, Some(peak)).unwrap();
        assert_eq!(another_factorys.held_peak(&name), Some(peak));
    }
    os.forget(&name, Some(LIMIT)).unwrap();
    assert_eq!(os.held_peak(&name), None);
    os.keep_held_peak(&name, None).unwrap();
}

#[test]
fn a_read_the_manager_refused_and_a_stop_with_no_answer_are_not_asked_again() {
    let refused = calls_to("echo 'Failed to connect to bus' >&2; exit 1", |os| {
        assert!(os.promised().is_err());
    });
    assert_eq!(refused, 1);
    let stopped = calls_to("exec sleep 60", |os| assert!(os.stop(&name()).is_err()));
    assert_eq!(stopped, 1);
}

#[test]
fn forgetting_a_failed_job_says_there_was_no_answer_whichever_of_its_calls_got_none() {
    for silent in ["stop", "show", "reset-failed"] {
        let dir = tempfile::tempdir().unwrap();
        let program = script(
            dir.path(),
            "systemctl",
            &format!(
                "[ \"$2\" != {silent} ] || exec sleep 60\n[ \"$2\" != show ] || printf 'LoadState=loaded\\nActiveState=failed\\n'"
            ),
        );
        let os = Systemd::new().with_systemctl(&program).with_limit(LIMIT);
        let forgot = os.forget(&name(), Some(Duration::ZERO));
        assert!(
            matches!(forgot, Err(ForgetError::NoAnswer { .. })),
            "no answer to {silent}: {forgot:?}"
        );
    }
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

fn never_started_in(dir: &Path) -> JobSpec {
    JobSpec {
        cpu_weight: None,
        sandbox: None,
        name: name(),
        command: vec![String::from("true")],
        dir: dir.to_path_buf(),
        env: BTreeMap::new(),
        output: dir.join("out"),
        memory_max: None,
        memory_needed: None,
        memory_earlier_peak: None,
        memory_earlier_curve: None,
        launched_at: jiff::Timestamp::UNIX_EPOCH,
        until_stopped: false,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(1),
        time_limit: None,
    }
}

fn a_missing_systemd_run_is_a_start_nobody_was_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let os = Systemd::new().with_systemd_run("/nonexistent/systemd-run");
    let refused = os.start(&never_started_in(dir.path()));
    assert!(
        matches!(refused, Err(StartError::NotAsked { .. })),
        "{refused:?}"
    );
}

fn a_hanging_systemd_run_is_an_unreachable_start() {
    let dir = tempfile::tempdir().unwrap();
    let hang = script(dir.path(), "systemd-run", "exec sleep 60");
    let os = Systemd::new().with_systemd_run(&hang).with_limit(LIMIT);
    let spec = never_started_in(dir.path());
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
        let answered = os.manager_answers();
        assert!(
            matches!(answered, Err(NoManager::NoAnswer(_))),
            "{file}: {answered:?}"
        );
    }
}

fn a_missing_systemctl_is_unknown() {
    let os = Systemd::new().with_systemctl("/nonexistent/systemctl");
    assert!(matches!(os.observe(&name()), Observed::Unknown { .. }));
    assert!(os.names("wf-").is_err());
    let answered = os.manager_answers();
    assert!(
        matches!(answered, Err(NoManager::Missing { .. })),
        "{answered:?}"
    );
}

fn a_systemctl_that_is_there_but_does_not_run_is_not_called_missing() {
    let dir = tempfile::tempdir().unwrap();
    let not_executable = dir.path().join("not-executable");
    os::write_program_with_mode(&not_executable, "#!/bin/sh\n", 0o644).unwrap();
    let without_its_shell = dir.path().join("without-its-shell");
    os::write_program(&without_its_shell, "#!/nonexistent/sh\n").unwrap();
    for program in [not_executable, without_its_shell] {
        let answered = Systemd::new().with_systemctl(&program).manager_answers();
        assert!(
            matches!(answered, Err(NoManager::NoAnswer(_))),
            "{}: {answered:?}",
            program.display()
        );
    }
}

#[test]
fn every_call_has_a_time_limit_and_a_bad_answer_is_never_absent() {
    a_hanging_systemctl_is_unknown_within_the_limit_and_never_absent();
    a_hanging_systemd_run_is_an_unreachable_start();
    a_missing_systemd_run_is_a_start_nobody_was_asked_for();
    garbage_or_a_failing_systemctl_is_unknown();
    a_missing_systemctl_is_unknown();
    a_systemctl_that_is_there_but_does_not_run_is_not_called_missing();
    a_meminfo_that_never_answers_is_unknown_within_the_limit();
}

#[test]
fn asking_whether_the_manager_answers_is_one_read_that_keeps_systemctls_words_when_it_fails() {
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("calls");
    let answers = script(
        dir.path(),
        "answers",
        &format!("echo \"$*\" >> {}\necho Version=259", calls.display()),
    );
    assert_eq!(
        Systemd::new().with_systemctl(&answers).manager_answers(),
        Ok(())
    );
    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        "--user show --property Version\n"
    );
    let no_bus = script(
        dir.path(),
        "no-bus",
        "echo 'Failed to connect to bus: No medium found' >&2; exit 1",
    );
    let refused = Systemd::new()
        .with_systemctl(&no_bus)
        .manager_answers()
        .unwrap_err();
    let said = refused.to_string();
    assert!(said.contains("No medium found"), "{said}");
}

fn service(command: &str, dir: &Path) -> Service {
    Service {
        name: JobName::new("wf-test-keeper-never-started").unwrap(),
        description: String::from("a service never started"),
        command: vec![String::from(command)],
        dir: dir.to_path_buf(),
        env: BTreeMap::new(),
        output: dir.join("out"),
    }
}

#[test]
fn a_changed_unit_whose_reload_failed_is_reloaded_on_the_next_install() {
    let dir = tempfile::tempdir().unwrap();
    let units = dir.path().join("units");
    let calls = dir.path().join("calls");
    let fail_once = dir.path().join("fail-once");
    let systemctl = script(
        dir.path(),
        "systemctl",
        &format!(
            "echo \"$*\" >> {calls}\ncase \"$*\" in *daemon-reload*) if [ -e {fail} ]; then rm {fail}; exit 1; fi;; esac\nexit 0",
            calls = calls.display(),
            fail = fail_once.display()
        ),
    );
    let os = Systemd::new()
        .with_systemctl(&systemctl)
        .with_runtime_systemd_unit_dir(&units);
    let first = service("/bin/first", dir.path());
    let second = service("/bin/second", dir.path());
    assert_eq!(os.service_env(&first.name).unwrap(), None);
    assert_eq!(os.install_service(&first).unwrap(), Installed::New);
    assert_eq!(
        os.service_env(&first.name).unwrap(),
        Some(first.env.clone())
    );
    std::fs::write(&fail_once, "").unwrap();
    assert!(os.install_service(&second).is_err());
    let unit = std::fs::read_to_string(units.join(first.name.systemd_unit())).unwrap();
    assert!(
        unit.contains("/bin/first"),
        "a unit systemd was never told about is put back:\n{unit}"
    );
    assert_eq!(os.install_service(&second).unwrap(), Installed::Changed);
    let reloads = std::fs::read_to_string(&calls)
        .unwrap()
        .lines()
        .filter(|line| line.contains("daemon-reload"))
        .count();
    assert_eq!(
        reloads, 2,
        "the second install of the changed unit reloads again"
    );
}

#[test]
fn an_unchanged_unit_is_reloaded_only_while_systemd_still_has_an_earlier_file_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("calls");
    let stale = dir.path().join("stale");
    let systemctl = script(
        dir.path(),
        "systemctl",
        &format!(
            "echo \"$*\" >> {calls}\ncase \"$*\" in *NeedDaemonReload*) if [ -e {stale} ]; then echo NeedDaemonReload=yes; else echo NeedDaemonReload=no; fi;; *daemon-reload*) rm -f {stale};; esac\nexit 0",
            calls = calls.display(),
            stale = stale.display()
        ),
    );
    let os = Systemd::new()
        .with_systemctl(&systemctl)
        .with_runtime_systemd_unit_dir(dir.path().join("units"));
    let keeper = service("/bin/keeper", dir.path());
    let reloads = || {
        std::fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .filter(|line| line.contains("daemon-reload"))
            .count()
    };
    assert_eq!(os.install_service(&keeper).unwrap(), Installed::New);
    assert_eq!(os.install_service(&keeper).unwrap(), Installed::Unchanged);
    assert_eq!(reloads(), 0, "systemd has the unit as it stands");
    std::fs::write(&stale, "").unwrap();
    for _ in 0..2 {
        assert_eq!(os.install_service(&keeper).unwrap(), Installed::Unchanged);
        assert_eq!(
            reloads(),
            1,
            "an install cut off before its reload is finished by the next one"
        );
    }
}

#[test]
fn a_disabled_service_keeps_its_file_and_the_next_install_enables_it() {
    let dir = tempfile::tempdir().unwrap();
    let (units, calls) = (dir.path().join("units"), dir.path().join("calls"));
    let systemctl = script(
        dir.path(),
        "systemctl",
        &format!("echo \"$*\" >> {}", calls.display()),
    );
    let os = Systemd::new()
        .with_systemctl(&systemctl)
        .with_runtime_systemd_unit_dir(&units);
    let keeper = service("/bin/keeper", dir.path());
    os.install_service(&keeper).unwrap();
    os.disable_service(&keeper.name).unwrap();
    assert!(units.join(keeper.name.systemd_unit()).exists());
    assert_eq!(os.install_service(&keeper).unwrap(), Installed::Unchanged);
    let said = std::fs::read_to_string(&calls).unwrap();
    let verbs: Vec<&str> = said
        .lines()
        .filter_map(|call| call.split(' ').nth(1))
        .filter(|verb| verb.ends_with("able"))
        .collect();
    assert_eq!(verbs, ["enable", "disable", "enable"], "{said}");
}
