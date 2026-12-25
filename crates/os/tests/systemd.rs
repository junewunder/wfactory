#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use os::{Cores, End, How, InUse, JobName, JobSpec, Memory, Observed, Os, Sandbox, Systemd};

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
        let dir = tempfile::tempdir().unwrap();
        Unit {
            os: Systemd::new().admitting_apart_in(dir.path()),
            name: JobName::new(name).unwrap(),
            dir,
        }
    }

    fn spec(&self, command: &[&str]) -> JobSpec {
        JobSpec {
            cpu_weight: None,
            sandbox: None,
            name: self.name.clone(),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            dir: self.dir.path().to_path_buf(),
            env: BTreeMap::new(),
            output: self.output(),
            memory_max: None,
            memory_needed: None,
            memory_earlier_peak: None,
            memory_earlier_curve: None,
            launched_at: jiff::Timestamp::UNIX_EPOCH,
            until_stopped: false,
            slots: Vec::new(),
            stop_timeout: Duration::from_secs(5),
            time_limit: None,
        }
    }

    fn starts_through(&mut self, changes_each_word: &str) {
        let starter = self.dir.path().join("systemd-run");
        let script = format!(
            "#!/bin/sh\nfor word do shift; {changes_each_word}; set -- \"$@\" \"$word\"; done\nexec systemd-run \"$@\"\n"
        );
        os::write_program(&starter, script).unwrap();
        self.os = self.os.clone().with_systemd_run(starter);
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

    fn running_once_the_kernel_has_added_up_what_it_holds(&self) -> Observed {
        self.until(|seen| {
            matches!(
                seen,
                Observed::Running {
                    memory_in_use: Some(InUse {
                        held: Some(1..),
                        ..
                    }),
                    ..
                }
            )
        })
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
    assert!(matches!(running, Observed::Running { pid, .. } if pid > 0));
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

const WAITS_FOR_THE_WORD: &str =
    test_services::wait_in_sh!(until "[ -e go ]", "the test to let the job go on");

fn counts_calls(unit: &mut Unit) -> std::path::PathBuf {
    let calls = unit.dir.path().join("calls");
    let counting = unit.dir.path().join("systemctl");
    let script = format!(
        "#!/bin/sh\necho \"$2\" >> '{}'\nexec systemctl \"$@\"\n",
        calls.display()
    );
    os::write_program(&counting, script).unwrap();
    unit.os = unit.os.clone().with_systemctl(counting);
    calls
}

#[test]
fn however_often_a_running_job_is_looked_at_systemd_is_asked_no_more_until_it_ends() {
    let mut unit = Unit::new("followed");
    let calls = counts_calls(&mut unit);
    unit.start(&["sh", "-c", &format!("{WAITS_FOR_THE_WORD}; exit 3")]);
    let Observed::Running { pid, .. } = unit.running_once_the_kernel_has_added_up_what_it_holds()
    else {
        panic!("not running");
    };
    let asked_to_find_it_running = std::fs::read_to_string(&calls).unwrap();
    for _ in 0..50 {
        let seen = unit.observe();
        assert!(
            matches!(seen, Observed::Running { pid: same, memory_in_use: Some(InUse { with_files: 1.., held: Some(1..) }) } if same == pid),
            "{seen:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        asked_to_find_it_running,
        "systemd's user manager answers all jobs of the machine one at a time: look at the main process it named, and ask again once that is gone"
    );
    std::fs::write(unit.dir.path().join("go"), "").unwrap();
    assert_eq!(unit.ended().how, How::Exited { code: 3 });
}

#[test]
fn a_followed_job_ends_as_one_who_never_followed_it_sees_it_end() {
    let kill = |unit: &Unit, pid: u32| {
        let pid = pid.to_string();
        std::process::Command::new("kill")
            .args(["-9", &pid])
            .current_dir(unit.dir.path())
            .status()
            .unwrap()
    };
    let word = |unit: &Unit, _: u32| std::fs::write(unit.dir.path().join("go"), "").unwrap();
    let nothing = |_: &Unit, _: u32| {};
    let limited = |unit: &Unit| JobSpec {
        time_limit: Some(Duration::from_secs(1)),
        ..unit.spec(&["sleep", "60"])
    };
    let greedy = |unit: &Unit| JobSpec {
        memory_max: Some(20 << 20),
        ..unit.spec(&[
            "sh",
            "-c",
            &format!("{WAITS_FOR_THE_WORD}; exec tail /dev/zero"),
        ])
    };
    let sleeps = |unit: &Unit| unit.spec(&["sleep", "60"]);
    let ended = |what: &str,
                 spec: &dyn Fn(&Unit) -> JobSpec,
                 act: &dyn Fn(&Unit, u32),
                 is: &dyn Fn(&End) -> bool| {
        let unit = Unit::new(what);
        unit.os.start(&spec(&unit)).unwrap();
        let first_seen =
            unit.until(|seen| matches!(seen, Observed::Running { .. } | Observed::Ended(_)));
        if let Observed::Running { pid, .. } = first_seen {
            act(&unit, pid);
        }
        let end = unit.ended();
        assert!(is(&end), "{what}: {end:?}");
        assert_eq!(
            Systemd::new().observe(&unit.name),
            Observed::Ended(end),
            "{what}"
        );
    };
    ended(
        "killed",
        &sleeps,
        &|unit, pid| assert!(kill(unit, pid).success()),
        &|end| end.how == How::Signaled { signal: 9 },
    );
    ended("limited", &limited, &nothing, &|end| end.timed_out);
    ended("greedy", &greedy, &word, &|end| end.how == How::OutOfMemory);
}

#[test]
fn a_followed_job_someone_else_stops_is_seen_gone() {
    let unit = Unit::new("elsewhere");
    unit.start(&["sleep", "60"]);
    unit.until(|seen| matches!(seen, Observed::Running { .. }));
    let elsewhere = Systemd::new();
    elsewhere.stop(&unit.name).unwrap();
    unit.until(|seen| *seen == Observed::Absent);
    until(&elsewhere, &unit.name, |seen| *seen == Observed::Absent);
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
    unit.running_once_the_kernel_has_added_up_what_it_holds();
    let held = unit.os.memory_held(&unit.name);
    assert!(
        matches!(held, Memory::Known { bytes } if bytes > 0),
        "{held:?}"
    );
    let seen = unit.observe();
    assert!(
        matches!(
            seen,
            Observed::Running {
                memory_in_use: Some(InUse {
                    held: Some(1..),
                    ..
                }),
                ..
            }
        ),
        "what it holds is read from the memory.stat of its control group: {seen:?}"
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

#[test]
fn the_machine_has_cores_and_a_one_minute_load_and_an_unreadable_load_is_unknown() {
    let cores = Systemd::new().cores();
    assert!(
        matches!(cores, Cores::Known { count, load_one_minute } if count > 0 && load_one_minute >= 0.0),
        "{cores:?}"
    );
    let used = Systemd::new().cpu_used_by_all().unwrap();
    assert!(used > Duration::ZERO, "{used:?}");
    let missing = Systemd::new()
        .with_cgroups("/nonexistent")
        .cpu_used_by_all();
    assert!(missing.is_err(), "{missing:?}");
    let missing = Systemd::new().with_loadavg("/nonexistent/loadavg").cores();
    assert!(matches!(missing, Cores::Unknown { .. }), "{missing:?}");
    let missing = Systemd::new()
        .with_cores_online("/nonexistent/online")
        .cores();
    assert!(matches!(missing, Cores::Unknown { .. }), "{missing:?}");
}

#[test]
fn a_running_job_has_an_oom_score_adjust_of_500_so_the_kernel_kills_it_first() {
    let unit = Unit::new("oomscore");
    unit.start(&["sh", "-c", "echo ready-$$; exec sleep 30"]);
    let pid = match unit.until(|seen| matches!(seen, Observed::Running { .. })) {
        Observed::Running { pid, .. } => pid,
        other => panic!("{other:?}"),
    };
    until_output(&unit, &format!("ready-{pid}\n"));
    let adjust = std::fs::read_to_string(format!("/proc/{pid}/oom_score_adj")).unwrap();
    assert_eq!(
        adjust.trim(),
        "500",
        "check the running process {pid} and its unit's OOMScoreAdjust: {:?}, {:?}",
        std::fs::read_to_string(format!("/proc/{pid}/comm")),
        std::process::Command::new("systemctl")
            .args([
                "--user",
                "show",
                "-p",
                "MainPID,SubState,OOMScoreAdjust",
                &unit.name.systemd_unit(),
            ])
            .output()
    );
}

struct SliceWithoutTheProcessorController(String);

impl SliceWithoutTheProcessorController {
    fn new() -> SliceWithoutTheProcessorController {
        let slice = SliceWithoutTheProcessorController(format!("wftest{}.slice", random_hex()));
        std::fs::create_dir_all(slice.file().parent().unwrap()).unwrap();
        std::fs::write(slice.file(), "[Slice]\nDisableControllers=cpu\n").unwrap();
        slice
    }

    fn file(&self) -> std::path::PathBuf {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap();
        std::path::PathBuf::from(runtime)
            .join("systemd/user")
            .join(&self.0)
    }
}

impl Drop for SliceWithoutTheProcessorController {
    fn drop(&mut self) {
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "stop", &self.0])
            .output();
        let _ = std::fs::remove_file(self.file());
    }
}

const LEAVES_OUT_THE_SLICE: &str = "case $word in --slice=*) continue;; esac";

#[test]
fn a_job_runs_in_the_slice_all_jobs_share_and_the_slice_has_the_low_weight() {
    let unit = Unit::new("inslice");
    unit.start(&["sleep", "30"]);
    let group = shown_of(&unit, "ControlGroup");
    assert!(
        group.ends_with(&format!("/{}/{}", os::JOBS_SLICE, unit.name.systemd_unit())),
        "{group}"
    );
    for kind in ["CPUWeight", "IOWeight"] {
        assert_eq!(shown_of_unit(os::JOBS_SLICE, kind), "20", "{kind}");
        assert_eq!(shown_of(&unit, kind), "[not set]", "{kind}");
    }
}

#[test]
fn a_job_in_the_slice_and_one_begun_outside_it_are_found_again_after_a_restart_and_stopped() {
    let inside = Unit::new("inside");
    let mut outside = Unit::new("outside");
    outside.starts_through(LEAVES_OUT_THE_SLICE);
    for (unit, in_slice) in [(&inside, true), (&outside, false)] {
        unit.start(&["sleep", "60"]);
        let group = shown_of(unit, "ControlGroup");
        assert_eq!(group.contains(os::JOBS_SLICE), in_slice, "{group}");
        let restarted = Systemd::new().admitting_apart_in(unit.dir.path());
        until(&restarted, &unit.name, |seen| {
            matches!(seen, Observed::Running { .. })
        });
        assert_eq!(
            restarted.names(unit.name.as_str()).unwrap(),
            std::slice::from_ref(&unit.name)
        );
        restarted.stop(&unit.name).unwrap();
        until(&restarted, &unit.name, |seen| *seen == Observed::Absent);
    }
}

#[test]
fn a_job_starts_outside_the_slice_where_the_system_refuses_it() {
    let mut unit = Unit::new("noslice");
    unit.starts_through(
        "case $word in --slice=*) echo \"Unit ${word#--slice=} is masked.\" >&2; exit 1;; esac",
    );
    let systemctl = unit.dir.path().join("systemctl");
    os::write_program(
        &systemctl,
        format!(
            "#!/bin/sh\ncase \"$*\" in *{0}*) echo 'Unit {0} is masked.' >&2; exit 1;; esac\nexec systemctl \"$@\"\n",
            os::JOBS_SLICE
        ),
    )
    .unwrap();
    unit.os = unit.os.clone().with_systemctl(systemctl);
    unit.start(&["sleep", "30"]);
    unit.until(|seen| matches!(seen, Observed::Running { .. }));
    let group = shown_of(&unit, "ControlGroup");
    assert!(!group.contains(os::JOBS_SLICE), "{group}");
}

fn shown_of(unit: &Unit, property: &str) -> String {
    shown_of_unit(&unit.name.systemd_unit(), property)
}

fn shown_of_unit(unit: &str, property: &str) -> String {
    let shown = std::process::Command::new("systemctl")
        .args(["--user", "show", "--value", "-p", property])
        .arg(unit)
        .output()
        .unwrap();
    String::from_utf8(shown.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_weight_is_a_property_of_the_service_and_a_job_without_one_has_none() {
    for (what, weight, shown) in [("heavy", Some(400), "400"), ("usual", None, "[not set]")] {
        let unit = Unit::new(what);
        let spec = JobSpec {
            cpu_weight: weight,
            ..unit.spec(&["sleep", "30"])
        };
        unit.os.start(&spec).unwrap();
        assert_eq!(shown_of(&unit, "CPUWeight"), shown);
    }
}

#[test]
fn a_job_with_a_weight_starts_where_the_processor_has_no_cgroup_controller() {
    let slice = SliceWithoutTheProcessorController::new();
    let mut unit = Unit::new("nocpu");
    unit.starts_through(&format!(
        "case $word in --slice=*) word=--slice={};; esac",
        slice.0
    ));
    let spec = JobSpec {
        cpu_weight: Some(400),
        ..unit.spec(&["sleep", "30"])
    };
    unit.os.start(&spec).unwrap();
    unit.until(|seen| matches!(seen, Observed::Running { .. }));
    let cgroup = shown_of(&unit, "ControlGroup");
    assert!(cgroup.contains(&slice.0), "{cgroup}");
    let controllers =
        std::fs::read_to_string(format!("/sys/fs/cgroup{cgroup}/cgroup.controllers")).unwrap();
    assert!(
        !controllers.split_whitespace().any(|name| name == "cpu"),
        "{controllers}"
    );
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
fn a_job_whose_start_waits_behind_another_unit_is_not_started_and_already_holds_what_it_promised() {
    let ahead = Unit::new("ahead");
    let queued = Unit::new("queued");
    let ahead_unit = ahead.name.systemd_unit();
    systemd_run_no_block(
        ahead.name.as_str(),
        &["Type=oneshot", "RemainAfterExit=yes"],
        &["sleep", "3"],
    );
    ahead.until(|seen| *seen == Observed::Starting);
    let admitted_in = queued.os.admits().apart_in().unwrap();
    systemd_run_no_block(
        queued.name.as_str(),
        &[
            &format!("After={ahead_unit}"),
            "RemainAfterExit=yes",
            &format!(
                "Environment={}={admitted_in} WF_MEMORY_NEEDED=123 WF_SLOTS=heavy",
                os::ADMITTED_IN_ENV
            ),
        ],
        &["sleep", "30"],
    );
    let promised = queued.os.promised().unwrap();
    assert_eq!(queued.observe(), Observed::NotStarted);
    assert_eq!(promised.len(), 1, "{promised:?}");
    assert!(!promised[0].started, "{promised:?}");
    assert_eq!(promised[0].memory_needed, Some(123));
    assert_eq!(promised[0].slots, ["heavy"]);
    queued.until(|seen| matches!(seen, Observed::Running { .. }));
    assert!(queued.os.promised().unwrap()[0].started);
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on the real service manager measures its deadline on the clock"
)]
fn until_shown(unit: &Unit, property: &str, wanted: impl Fn(&str) -> bool) {
    let started = Instant::now();
    loop {
        let shown = shown_of(unit, property);
        if wanted(&shown) {
            return;
        }
        assert!(
            started.elapsed() < DEADLINE,
            "{}: {property} is still {shown:?} after {DEADLINE:?}",
            unit.name
        );
        std::thread::sleep(POLL);
    }
}

#[test]
fn a_service_that_runs_waits_as_long_as_its_failed_starts_made_it_until_they_are_forgotten() {
    let unit = Unit::new("failedstarts");
    systemd_run_no_block(
        unit.name.as_str(),
        &[
            &format!("WorkingDirectory={}", unit.dir.path().display()),
            &format!("StandardOutput=append:{}", unit.output().display()),
            "StartLimitIntervalSec=0",
            "Restart=on-failure",
            "RestartSec=100ms",
            "RestartSteps=2",
            "RestartMaxDelaySec=2s",
        ],
        &[
            "sh",
            "-c",
            "test -e mended && echo runs && exec sleep 60; exit 1",
        ],
    );
    until_shown(&unit, "NRestarts", |restarts| {
        restarts.parse::<u32>().unwrap() >= 2
    });
    std::fs::write(unit.dir.path().join("mended"), "").unwrap();
    until_output(&unit, "runs");
    let Observed::Running { pid, .. } = unit.observe() else {
        panic!("not running");
    };
    assert_eq!(shown_of(&unit, "RestartUSecNext"), "2s");
    unit.os.forget_failed_starts(&unit.name).unwrap();
    assert_eq!(shown_of(&unit, "RestartUSecNext"), "100ms");
    assert_eq!(shown_of(&unit, "MainPID"), pid.to_string());
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    until_shown(&unit, "MainPID", |now| now != "0" && now != pid.to_string());
    assert_eq!(shown_of(&unit, "NRestarts"), "1");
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

const FENCE_PROBE: &str = r#"
seen() { if "$@" >/dev/null 2>&1; then echo "$PROBE=yes"; else echo "$PROBE=no"; fi; }
PROBE=home_read seen cat "$HOME_SECRET"
PROBE=checkout_read seen cat "$CHECKOUT/secret.txt"
PROBE=state_read seen cat "$STATE/state.txt"
PROBE=sees_read seen cat "$SEES/seen.txt"
PROBE=sees_write seen touch "$SEES/written.txt"
PROBE=tree_write seen touch "$TREE/written.txt"
PROBE=kept_write seen touch "$KEPT/written.txt"
PROBE=network seen sh -c 'tail -n +3 /proc/net/dev | grep -v "^ *lo:" | grep -q .'
PROBE=git_above seen git -C "$TREE" rev-parse --git-dir
PROBE=runtime_read seen sh -c 'ls -A "$XDG_RUNTIME_DIR" | grep -q .'
PROBE=manager seen systemctl --user show-environment
PROBE=shared_memory seen sh -c 'ls -A /dev/shm | grep -q .'
found=no
d="$TREE"
while [ "$d" != / ]; do
  d=$(dirname "$d")
  if [ -e "$d/secret.txt" ] || [ -e "$d/.git" ]; then found=yes; fi
done
echo "walk_up=$found"
echo done=yes
"#;

struct SharedMemoryMark(std::path::PathBuf);

impl SharedMemoryMark {
    fn new() -> SharedMemoryMark {
        let path = Path::new(os::SHARED_MEMORY).join(format!("wf-test-{}", random_hex()));
        std::fs::write(&path, "outside").unwrap();
        SharedMemoryMark(path)
    }
}

impl Drop for SharedMemoryMark {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct Layout {
    _held: Vec<tempfile::TempDir>,
    home_secret: std::path::PathBuf,
    checkout: std::path::PathBuf,
    state: std::path::PathBuf,
    sees: std::path::PathBuf,
}

impl Layout {
    fn tree(&self) -> std::path::PathBuf {
        self.state.join("keyed").join("lane").join("tree")
    }

    fn kept(&self) -> std::path::PathBuf {
        self.state.join("kept").join("lane")
    }
}

fn home() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME is set"))
}

fn laid_out(checkout_in_home: bool, state_in_checkout: bool) -> Layout {
    let in_home = tempfile::tempdir_in(home()).unwrap();
    let home_secret = in_home.path().join("home-secret.txt");
    std::fs::write(&home_secret, "home").unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let checkout = if checkout_in_home {
        in_home.path().join("checkout")
    } else {
        elsewhere.path().join("checkout")
    };
    let state = if state_in_checkout {
        checkout.join(".wf")
    } else {
        elsewhere.path().join("state")
    };
    let sees = elsewhere.path().join("sees");
    for dir in [&checkout, &state, &sees] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&checkout)
        .status()
        .unwrap();
    assert!(git.success());
    std::fs::write(checkout.join("secret.txt"), "checkout").unwrap();
    std::fs::write(state.join("state.txt"), "state").unwrap();
    std::fs::write(sees.join("seen.txt"), "seen").unwrap();
    let layout = Layout {
        _held: vec![in_home, elsewhere],
        home_secret,
        checkout,
        state,
        sees,
    };
    std::fs::create_dir_all(layout.tree()).unwrap();
    std::fs::create_dir_all(layout.kept()).unwrap();
    std::fs::create_dir_all(layout.state.join("jobs")).unwrap();
    layout
}

fn probed(layout: &Layout, what: &str) -> BTreeMap<String, String> {
    probed_in(layout, what, true)
}

fn probed_in(layout: &Layout, what: &str, fenced: bool) -> BTreeMap<String, String> {
    let unit = Unit::new(what);
    let shared = SharedMemoryMark::new();
    let output = layout.state.join("jobs").join(format!("{}.out", unit.name));
    let env = BTreeMap::from([
        (
            String::from("HOME_SECRET"),
            layout.home_secret.display().to_string(),
        ),
        (
            String::from("CHECKOUT"),
            layout.checkout.display().to_string(),
        ),
        (String::from("STATE"), layout.state.display().to_string()),
        (String::from("SEES"), layout.sees.display().to_string()),
        (String::from("TREE"), layout.tree().display().to_string()),
        (String::from("KEPT"), layout.kept().display().to_string()),
        (
            String::from("XDG_RUNTIME_DIR"),
            os::runtime_dir().display().to_string(),
        ),
        (
            String::from("DBUS_SESSION_BUS_ADDRESS"),
            format!("unix:path={}/bus", os::runtime_dir().display()),
        ),
    ]);
    let spec = JobSpec {
        dir: layout.tree(),
        env,
        output: output.clone(),
        sandbox: fenced.then(|| Sandbox {
            hidden: vec![home(), layout.checkout.clone(), layout.state.clone()],
            writable: vec![layout.tree(), layout.kept()],
            read_only: vec![layout.sees.clone()],
        }),
        ..unit.spec(&["sh", "-c", FENCE_PROBE])
    };
    unit.os.start(&spec).unwrap();
    let end = unit.ended();
    let said = std::fs::read_to_string(&output).unwrap_or_default();
    assert_eq!(end.how, How::Exited { code: 0 }, "{said}");
    drop(shared);
    said.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(probe, answer)| (probe.to_owned(), answer.to_owned()))
        .collect()
}

fn assert_fenced(layout: &Layout, what: &str) {
    let answers = probed(layout, what);
    let wanted = [
        ("home_read", "no"),
        ("checkout_read", "no"),
        ("state_read", "no"),
        ("sees_read", "yes"),
        ("sees_write", "no"),
        ("tree_write", "yes"),
        ("kept_write", "yes"),
        ("network", "no"),
        ("git_above", "no"),
        ("walk_up", "no"),
        ("runtime_read", "no"),
        ("manager", "no"),
        ("shared_memory", "no"),
        ("done", "yes"),
    ];
    for (probe, answer) in wanted {
        assert_eq!(
            answers.get(probe).map(String::as_str),
            Some(answer),
            "{what}: {probe} in {answers:?}"
        );
    }
    assert!(layout.tree().join("written.txt").exists());
    assert!(layout.kept().join("written.txt").exists());
    assert!(!layout.sees.join("written.txt").exists());
}

#[test]
fn a_fenced_job_sees_its_tree_kept_folder_and_seen_paths_and_nothing_of_home_checkout_or_state_with_the_state_in_the_checkout_under_home()
 {
    assert_fenced(&laid_out(true, true), "fence-in-home");
}

#[test]
fn a_fenced_job_sees_nothing_of_a_checkout_and_a_state_folder_apart_under_tmp() {
    assert_fenced(&laid_out(false, false), "fence-in-tmp");
}

#[test]
fn a_fenced_job_sees_nothing_of_a_checkout_under_tmp_whose_state_folder_is_inside_it() {
    assert_fenced(&laid_out(false, true), "fence-tmp-inside");
}

#[test]
fn the_same_probe_unfenced_reads_and_writes_all_a_fenced_one_cannot() {
    let answers = probed_in(&laid_out(true, true), "fence-off", false);
    for probe in [
        "home_read",
        "checkout_read",
        "state_read",
        "sees_write",
        "git_above",
        "walk_up",
        "runtime_read",
        "manager",
        "shared_memory",
    ] {
        assert_eq!(
            answers.get(probe).map(String::as_str),
            Some("yes"),
            "{probe} in {answers:?}"
        );
    }
}

#[test]
fn a_fenced_job_systemd_cannot_set_up_ends_with_a_setup_exit_code() {
    let unit = Unit::new("fence-missing");
    let spec = JobSpec {
        sandbox: Some(Sandbox {
            hidden: vec![home()],
            writable: Vec::new(),
            read_only: vec![unit.dir.path().join("missing")],
        }),
        ..unit.spec(&["true"])
    };
    unit.os.start(&spec).unwrap();
    let How::Exited { code } = unit.ended().how else {
        panic!("not an exit");
    };
    assert!(os::SETUP_EXIT_CODES.contains(&code), "exit {code}");
}

fn environment_of(fenced: bool, what: &str) -> BTreeMap<String, String> {
    let layout = laid_out(false, false);
    let unit = Unit::new(what);
    let output = layout.state.join("jobs").join(format!("{}.out", unit.name));
    let spec = JobSpec {
        dir: layout.tree(),
        env: BTreeMap::from([
            (String::from("PASSED"), String::from("a value with spaces")),
            (String::from("PATH"), String::from("/usr/bin:/bin")),
        ]),
        output: output.clone(),
        memory_needed: Some(1024),
        slots: vec![String::from("heavy")],
        sandbox: fenced.then(|| Sandbox {
            hidden: vec![home(), layout.state.clone()],
            writable: vec![layout.tree(), layout.kept()],
            read_only: Vec::new(),
        }),
        ..unit.spec(&["env"])
    };
    unit.os.start(&spec).unwrap();
    let end = unit.ended();
    let said = std::fs::read_to_string(&output).unwrap_or_default();
    assert_eq!(end.how, How::Exited { code: 0 }, "{said}");
    said.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

#[test]
fn a_fenced_job_gets_exactly_the_passed_environment_and_nothing_the_user_manager_or_the_promise_sets()
 {
    let unfenced = environment_of(false, "env-open");
    for set_by_systemd in ["INVOCATION_ID", "XDG_RUNTIME_DIR", "WF_SLOTS"] {
        assert!(
            unfenced.contains_key(set_by_systemd),
            "{set_by_systemd} in {unfenced:?}"
        );
    }
    let fenced = environment_of(true, "env-fenced");
    assert_eq!(
        fenced,
        BTreeMap::from([
            (String::from("PASSED"), String::from("a value with spaces")),
            (String::from("PATH"), String::from("/usr/bin:/bin")),
        ])
    );
}

#[test]
fn the_network_guard_refuses_to_run_a_command_that_can_list_an_interface_besides_the_loopback() {
    let listed = std::fs::read_to_string("/proc/net/dev").unwrap();
    let reachable: Vec<&str> = listed
        .lines()
        .skip(2)
        .filter_map(|line| line.split(':').next())
        .map(str::trim)
        .filter(|name| *name != "lo")
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let ran = dir.path().join("ran");
    let guarded = std::process::Command::new("sh")
        .args(["-c", os::OWN_NETWORK_GUARD, "net:[0]", "touch"])
        .arg(&ran)
        .output()
        .unwrap();
    if reachable.is_empty() {
        assert_eq!(guarded.status.code(), Some(0), "{guarded:?}");
        assert!(ran.exists());
        return;
    }
    assert_eq!(
        guarded.status.code(),
        Some(os::NO_OWN_NETWORK_EXIT),
        "{guarded:?}"
    );
    assert!(
        String::from_utf8_lossy(&guarded.stderr).contains("can reach the network interface"),
        "{guarded:?}"
    );
    assert!(!ran.exists());
}

#[test]
fn the_network_guard_refuses_to_run_a_command_in_the_network_namespace_wf_runs_in() {
    let dir = tempfile::tempdir().unwrap();
    let ran = dir.path().join("ran");
    let host = os::Host::here().unwrap();
    let guarded = |network: &str| {
        std::process::Command::new("sh")
            .args(["-c", os::OWN_NETWORK_GUARD, network, "touch"])
            .arg(&ran)
            .output()
            .unwrap()
    };
    let refused = guarded(&host.network);
    assert_eq!(refused.status.code(), Some(os::NO_OWN_NETWORK_EXIT));
    assert!(os::SETUP_EXIT_CODES.contains(&os::NO_OWN_NETWORK_EXIT));
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("PrivateNetwork was skipped"),
        "{refused:?}"
    );
    assert!(!ran.exists());
}

#[test]
fn a_fenced_job_named_by_a_relative_path_runs_the_script_in_its_own_tree() {
    let layout = laid_out(false, false);
    let unit = Unit::new("fence-relative");
    let scripts = layout.tree().join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let script = scripts.join("where.sh");
    os::write_program(&script, "#!/bin/sh\necho \"$0 $*\"\n").unwrap();
    let output = layout.state.join("jobs").join(format!("{}.out", unit.name));
    let spec = JobSpec {
        dir: layout.tree(),
        env: BTreeMap::from([(String::from("PATH"), String::from("/usr/bin:/bin"))]),
        output: output.clone(),
        sandbox: Some(Sandbox {
            hidden: vec![home(), layout.state.clone()],
            writable: vec![layout.tree(), layout.kept()],
            read_only: Vec::new(),
        }),
        ..unit.spec(&["scripts/where.sh", "--all"])
    };
    unit.os.start(&spec).unwrap();
    let end = unit.ended();
    let said = std::fs::read_to_string(&output).unwrap_or_default();
    assert_eq!(end.how, How::Exited { code: 0 }, "{said}");
    assert_eq!(said, format!("{} --all\n", script.display()));
}

struct FailingService {
    os: Systemd,
    service: os::Service,
    units: std::path::PathBuf,
}

impl FailingService {
    fn started(dir: &Path) -> FailingService {
        let units = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap())
            .join("systemd/user");
        std::fs::create_dir_all(&units).unwrap();
        let started = FailingService {
            os: Systemd::new().with_runtime_systemd_unit_dir(&units),
            service: os::Service {
                name: JobName::new(format!("wf-test-{}-service", random_hex())).unwrap(),
                description: String::from("a test's service that fails"),
                command: ["/bin/sh", "-c", "echo cannot go on; exit 78"]
                    .map(String::from)
                    .to_vec(),
                dir: dir.to_owned(),
                env: BTreeMap::new(),
                output: dir.join("out put"),
            },
            units,
        };
        started.os.install_service(&started.service).unwrap();
        started
            .os
            .start_service(&started.service.name, false)
            .unwrap();
        started
    }
}

impl Drop for FailingService {
    fn drop(&mut self) {
        let unit = self.service.name.systemd_unit();
        for verb in [&["disable", "--runtime"][..], &["reset-failed"]] {
            let _ = std::process::Command::new("systemctl")
                .arg("--user")
                .args(verb)
                .arg(&unit)
                .output();
        }
        let _ = std::fs::remove_file(self.units.join(unit));
    }
}

#[test]
fn a_service_the_manager_gave_up_on_is_listed_with_its_folder_command_and_output() {
    let dir = tempfile::tempdir().unwrap();
    let failing = FailingService::started(dir.path());
    let began = os::call_began();
    let seen = loop {
        let services = failing.os.services(failing.service.name.as_str()).unwrap();
        match &services[..] {
            [seen] if seen.state == os::ServiceState::GivenUp => break seen.clone(),
            other => assert!(began.elapsed() < DEADLINE, "{other:?}"),
        }
        std::thread::sleep(POLL);
    };
    assert_eq!(seen.dir, dir.path());
    assert_eq!(seen.command, failing.service.command);
    assert_eq!(seen.output.as_deref(), Some(&*failing.service.output));
    assert_eq!(seen.restarts, 0);
    assert!(seen.started_at.is_some() && seen.changed_at >= seen.started_at);
    let elsewhere = Systemd::new().with_runtime_systemd_unit_dir(dir.path());
    assert_eq!(
        elsewhere.services(failing.service.name.as_str()),
        Ok(Vec::new()),
        "a service of another folder is not its own"
    );
}
