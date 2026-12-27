#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use os::{How, JobName, JobSpec, Memory, Observed, Os, Sandbox, StartError, Systemd};
use test_services::{OwnedServices, StandIn, own_services};

const LOOKS: u32 = 600;
const BETWEEN_LOOKS: Duration = Duration::from_millis(50);
const SOON: Duration = Duration::from_millis(400);
const LONG: Duration = Duration::from_secs(20);
const HANDED_ON_BY_NAME: &str = "CARGO_MANIFEST_DIR";

fn until<T>(what: &str, look: impl Fn() -> Option<T>) -> T {
    for _ in 0..LOOKS {
        if let Some(seen) = look() {
            return seen;
        }
        std::thread::sleep(BETWEEN_LOOKS);
    }
    panic!("never {what}");
}

struct Manager {
    os: Systemd,
    prefix: String,
    dir: tempfile::TempDir,
    stand_in: Option<StandIn>,
}

static MANAGERS: AtomicU32 = AtomicU32::new(0);

impl Manager {
    fn new(os: Systemd, dir: tempfile::TempDir, stand_in: Option<StandIn>) -> Manager {
        let prefix = format!(
            "wf-test-stand-in-{}-{}-",
            std::process::id(),
            MANAGERS.fetch_add(1, Ordering::Relaxed)
        );
        Manager {
            os: os.admitting_apart_in(dir.path()),
            prefix,
            dir,
            stand_in,
        }
    }

    fn real() -> Manager {
        Manager::new(Systemd::new(), tempfile::tempdir().unwrap(), None)
    }

    fn stand_in() -> Manager {
        let dir = tempfile::tempdir().unwrap();
        let stand_in = StandIn::install(dir.path().join("services")).unwrap();
        let os = Systemd::new()
            .with_systemctl(stand_in.systemctl())
            .with_systemd_run(stand_in.systemd_run());
        Manager::new(os, dir, Some(stand_in))
    }

    fn recording_its_calls(mut self) -> Manager {
        let systemctl = self.stand_in.as_ref().unwrap().systemctl();
        let recorder = self.dir.path().join("systemctl");
        os::write_program(
            &recorder,
            format!(
                "#!/bin/sh\n'{}' \"$@\"\ncode=$?\necho \"$2 exited $code\" >> '{}'\nexit $code\n",
                systemctl.display(),
                self.calls().display()
            ),
        )
        .unwrap();
        self.os = self.os.with_systemctl(recorder);
        self
    }

    fn calls(&self) -> PathBuf {
        self.dir.path().join("calls")
    }

    fn calls_to_forget(&self, spec: &JobSpec) -> Vec<String> {
        let _ = std::fs::remove_file(self.calls());
        self.os.forget(&spec.name, Some(spec.stop_timeout)).unwrap();
        let calls = std::fs::read_to_string(self.calls()).unwrap();
        calls.lines().map(String::from).collect()
    }

    fn name(&self, what: &str) -> JobName {
        JobName::new(format!("{}{what}", self.prefix)).unwrap()
    }

    fn sweeps(&self, whats: &[&str]) -> Option<OwnedServices> {
        let units: Vec<String> = whats
            .iter()
            .map(|what| self.name(what).systemd_unit())
            .collect();
        self.stand_in.is_none().then(|| own_services(&units, &[]))
    }

    fn environment_shown(&self, what: &str) -> String {
        let systemctl = self
            .stand_in
            .as_ref()
            .map_or_else(|| PathBuf::from("systemctl"), StandIn::systemctl);
        let shown = std::process::Command::new(systemctl)
            .args(["--user", "show", "-p", "Environment"])
            .arg(self.name(what).systemd_unit())
            .output()
            .unwrap();
        assert!(shown.status.success(), "{shown:?}");
        let shown = String::from_utf8(shown.stdout).unwrap();
        shown.strip_prefix("Environment=").unwrap().to_owned()
    }

    fn output(&self, what: &str) -> PathBuf {
        self.dir.path().join(format!("{what}.out"))
    }

    fn spec(&self, what: &str, command: &[&str]) -> JobSpec {
        JobSpec {
            slot_use: Default::default(),
            cpu_weight: None,
            sandbox: None,
            name: self.name(what),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            dir: self.dir.path().to_path_buf(),
            env: BTreeMap::new(),
            output: self.output(what),
            memory_max: None,
            memory_needed: None,
            memory_earlier_peak: None,
            memory_earlier_curve: None,
            launched_at: jiff::Timestamp::UNIX_EPOCH,
            until_stopped: false,
            keeps_awake: false,
            slots: Vec::new(),
            stop_timeout: LONG,
            time_limit: None,
        }
    }

    fn until_it_says(&self, what: &str, said: &str) -> String {
        until(&format!("said {said}: {what}"), || {
            std::fs::read_to_string(self.output(what))
                .ok()
                .filter(|written| written.contains(said))
        })
    }

    fn settled(&self, what: &str) -> Observed {
        until(&format!("settled: {what}"), || {
            let seen = self.os.observe(&self.name(what));
            let moving = matches!(
                seen,
                Observed::NotStarted
                    | Observed::Starting
                    | Observed::Running { .. }
                    | Observed::Unknown { .. }
            );
            (!moving).then_some(seen)
        })
    }
}

fn in_words(seen: &Observed) -> String {
    match seen {
        Observed::Running {
            pid: 1..,
            memory_in_use: Some(os::InUse {
                with_files: 1.., ..
            }),
        } => String::from("running"),
        Observed::Absent => String::from("absent"),
        Observed::Ended(end) => {
            let how = match end.how {
                How::Exited { code } => format!("exited {code}"),
                How::Signaled { signal } => format!("signaled {signal}"),
                How::OutOfMemory => String::from("out of memory"),
            };
            let measured = end.ended_at.is_some()
                && end.memory_peak.is_some_and(|peak| peak > 0)
                && end.cpu_ns.is_some_and(|cpu| cpu > 0);
            format!(
                "{how}{}{}",
                if end.timed_out { ", timed out" } else { "" },
                if measured { "" } else { ", not measured" }
            )
        }
        other => format!("{other:?}"),
    }
}

struct Row {
    what: &'static str,
    script: &'static str,
    time_limit: Option<Duration>,
    stop_timeout: Duration,
    is_stopped: bool,
    ends: &'static str,
}

const ROW: Row = Row {
    what: "",
    script: "",
    time_limit: None,
    stop_timeout: LONG,
    is_stopped: false,
    ends: "",
};

const JOBS: [Row; 10] = [
    Row {
        what: "passes",
        script: "exit 0",
        ends: "exited 0",
        ..ROW
    },
    Row {
        what: "fails",
        script: "exit 3",
        ends: "exited 3",
        ..ROW
    },
    Row {
        what: "killed",
        script: "kill -9 $$",
        ends: "signaled 9",
        ..ROW
    },
    Row {
        what: "terminated",
        script: "kill -TERM $$",
        ends: "signaled 15",
        ..ROW
    },
    Row {
        what: "stopped",
        script: "echo ready; exec sleep 60",
        is_stopped: true,
        ends: "absent",
        ..ROW
    },
    Row {
        what: "stopped-and-fails",
        script: "trap 'exit 4' TERM; echo ready; while :; do sleep 0.1; done",
        is_stopped: true,
        ends: "exited 4",
        ..ROW
    },
    Row {
        what: "ignores-its-stop",
        script: "trap '' TERM; echo ready; sleep 60",
        is_stopped: true,
        stop_timeout: SOON,
        ends: "signaled 9, timed out",
        ..ROW
    },
    Row {
        what: "past-its-limit",
        script: "exec sleep 60",
        time_limit: Some(SOON),
        ends: "signaled 15, timed out",
        ..ROW
    },
    Row {
        what: "inside-its-limit",
        script: "exit 0",
        time_limit: Some(LONG),
        ends: "exited 0",
        ..ROW
    },
    Row {
        what: "past-its-limit-and-passes",
        script: "trap 'exit 0' TERM; while :; do sleep 0.1; done",
        time_limit: Some(SOON),
        ends: "exited 0, timed out",
        ..ROW
    },
];

fn answers(manager: &Manager, row: &Row) -> Vec<String> {
    let name = manager.name(row.what);
    let mut answers = vec![in_words(&manager.os.observe(&name))];
    let mut spec = manager.spec(row.what, &["sh", "-c", row.script]);
    spec.time_limit = row.time_limit;
    spec.stop_timeout = row.stop_timeout;
    manager.os.start(&spec).unwrap();
    if row.is_stopped {
        manager.until_it_says(row.what, "ready");
        answers.push(in_words(&manager.os.observe(&name)));
        manager.os.stop(&name).unwrap();
    }
    let ended = manager.settled(row.what);
    answers.push(in_words(&ended));
    std::thread::sleep(BETWEEN_LOOKS);
    let asked_again = manager.os.observe(&name);
    assert_eq!(asked_again, ended, "{}", row.what);
    manager.os.stop(&name).unwrap();
    manager.os.forget(&name, None).unwrap();
    answers.push(in_words(&manager.os.observe(&name)));
    answers
}

#[test]
fn a_job_gives_the_same_answers_from_the_stand_in_and_from_real_systemd_however_it_ends() {
    let (stand_in, real) = (Manager::stand_in(), Manager::real());
    let _swept = real.sweeps(&JOBS.map(|row| row.what));
    std::thread::scope(|scope| {
        for row in &JOBS {
            let expected: Vec<&str> = ["absent"]
                .into_iter()
                .chain(row.is_stopped.then_some("running"))
                .chain([row.ends, "absent"])
                .collect();
            for (manager, whose) in [(&stand_in, "the stand-in"), (&real, "real systemd")] {
                let expected = expected.clone();
                scope.spawn(move || {
                    assert_eq!(answers(manager, row), expected, "{} from {whose}", row.what);
                });
            }
        }
    });
    let mut started = stand_in.stand_in.as_ref().unwrap().started();
    started.sort_unstable();
    let mut asked = JOBS.map(|row| stand_in.name(row.what).to_string());
    asked.sort_unstable();
    assert_eq!(started, asked);
}

#[test]
fn forgetting_a_job_that_ended_well_takes_two_calls_and_neither_fails() {
    let manager = Manager::stand_in().recording_its_calls();
    let spec = manager.spec("passes", &["true"]);
    manager.os.start(&spec).unwrap();
    assert_eq!(in_words(&manager.settled("passes")), "exited 0");
    assert_eq!(
        manager.calls_to_forget(&spec),
        ["stop exited 0", "show exited 0"]
    );
    assert_eq!(manager.os.observe(&spec.name), Observed::Absent);
}

#[test]
fn forgetting_a_job_that_failed_or_is_killed_at_its_stop_timeout_resets_it_once_and_leaves_nothing_listed()
 {
    let manager = Manager::stand_in().recording_its_calls();
    let fails = manager.spec("fails", &["sh", "-c", "exit 3"]);
    manager.os.start(&fails).unwrap();
    assert_eq!(in_words(&manager.settled("fails")), "exited 3");
    let mut ignores_its_stop = manager.spec(
        "ignores-its-stop",
        &["sh", "-c", "trap '' TERM; echo ready; sleep 60"],
    );
    ignores_its_stop.stop_timeout = SOON;
    manager.os.start(&ignores_its_stop).unwrap();
    manager.until_it_says("ignores-its-stop", "ready");
    for spec in [fails, ignores_its_stop] {
        assert_eq!(
            manager.calls_to_forget(&spec),
            [
                "stop exited 0",
                "show exited 0",
                "reset-failed exited 0",
                "show exited 0"
            ],
            "{}",
            spec.name
        );
        assert_eq!(manager.os.observe(&spec.name), Observed::Absent);
        assert!(
            !manager
                .os
                .names(&manager.prefix)
                .unwrap()
                .contains(&spec.name)
        );
    }
}

#[test]
fn both_refuse_a_program_that_is_nowhere_and_a_name_already_taken_and_end_one_that_cannot_run_with_203()
 {
    for manager in [Manager::stand_in(), Manager::real()] {
        let _swept = manager.sweeps(&["nowhere", "taken", "no-interpreter"]);
        let nowhere = manager.spec("nowhere", &["wf-no-such-program"]);
        let refused = manager.os.start(&nowhere).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("Failed to find executable wf-no-such-program"),
            "{refused}"
        );
        assert_eq!(manager.os.observe(&nowhere.name), Observed::Absent);

        let taken = manager.spec("taken", &["true"]);
        manager.os.start(&taken).unwrap();
        manager.settled("taken");
        let refused = manager.os.start(&taken).unwrap_err();
        assert!(
            matches!(&refused, StartError::Refused { message, .. } if message.contains("was already loaded")),
            "{refused}"
        );

        let program = manager.dir.path().join("no-interpreter");
        os::write_program(&program, "#!/no/such/interpreter\n").unwrap();
        let cannot_run = manager.spec("no-interpreter", &[program.to_str().unwrap()]);
        manager.os.start(&cannot_run).unwrap();
        assert!(
            in_words(&manager.settled("no-interpreter")).starts_with("exited 203"),
            "{:?}",
            manager.os.observe(&cannot_run.name)
        );
        for spec in [taken, cannot_run] {
            manager.os.forget(&spec.name, None).unwrap();
        }
    }
}

#[test]
fn both_run_a_job_in_its_folder_with_its_environment_and_tell_what_it_promised() {
    for manager in [Manager::stand_in(), Manager::real()] {
        let _swept = manager.sweeps(&["promises"]);
        let mut spec = manager.spec(
            "promises",
            &[
                "sh",
                "-c",
                "pwd; echo \"$GREETS\" >&2; echo \"$CARGO_MANIFEST_DIR\"; echo $WF_SLOTS; exec sleep 60",
            ],
        );
        let own = std::env::var(HANDED_ON_BY_NAME).unwrap();
        spec.env.insert(HANDED_ON_BY_NAME.into(), own.clone());
        spec.env.insert(
            String::from("GREETS"),
            String::from("a \"b\" $HOME WF_SLOTS=none"),
        );
        spec.cpu_weight = Some(400);
        spec.memory_needed = Some(1024);
        spec.slots = vec![String::from("heavy"), String::from("gpu")];
        manager.os.start(&spec).unwrap();
        assert_eq!(
            manager.until_it_says("promises", "heavy,gpu\n"),
            format!(
                "{}\na \"b\" $HOME WF_SLOTS=none\n{own}\nheavy,gpu\n",
                manager.dir.path().canonicalize().unwrap().display()
            )
        );
        let told = manager.environment_shown("promises");
        let entry = format!("{HANDED_ON_BY_NAME}={own}");
        assert!(told.split_whitespace().any(|word| word == entry), "{told}");
        let promised = manager.os.promised().unwrap();
        let [promise] = &promised[..] else {
            panic!("not one promise: {promised:?}");
        };
        assert_eq!(promise.name, spec.name);
        assert_eq!(promise.memory_needed, Some(1024));
        assert_eq!(promise.slots, spec.slots);
        assert!(matches!(promise.held, Memory::Known { bytes: 1.. }));
        assert!(matches!(
            manager.os.memory_held(&spec.name),
            Memory::Known { bytes: 1.. }
        ));
        assert_eq!(
            manager.os.names(&manager.prefix).unwrap(),
            [spec.name.clone()]
        );
        manager.os.manager_answers().unwrap();
        assert!(manager.os.environment().unwrap().contains_key("HOME"));
        manager.os.forget(&spec.name, None).unwrap();
        assert!(manager.os.promised().unwrap().is_empty());
    }
}

fn runs(pid: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit(')')
            .next()
            .is_some_and(|rest| !rest.trim_start().starts_with('Z'))
    })
}

#[test]
fn a_stop_ends_all_a_job_left_running_but_no_job_that_it_started() {
    let manager = Manager::stand_in();
    let script = format!(
        "setsid sleep 60 & echo \"left $!\"; systemd-run --user --unit {} --quiet --working-directory=/ -p StandardOutput=append:{} -p RemainAfterExit=yes -- sleep 60; echo ready",
        manager.name("started-by-a-job"),
        manager.output("started-by-a-job").display()
    );
    manager
        .os
        .start(&manager.spec("starts-a-job", &["sh", "-c", &script]))
        .unwrap();
    let said = manager.until_it_says("starts-a-job", "ready");
    let left = said.split_whitespace().nth(1).unwrap();
    assert_eq!(in_words(&manager.settled("starts-a-job")), "exited 0");
    assert!(runs(left), "a job that passed leaves its processes running");
    manager
        .os
        .forget(&manager.name("starts-a-job"), None)
        .unwrap();
    assert!(!runs(left), "{left} outlived the stop of its job");
    let other = manager.os.observe(&manager.name("started-by-a-job"));
    assert_eq!(in_words(&other), "running");
}

fn parent_of(pid: u32) -> u32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let (_, after_the_name) = stat.rsplit_once(')').unwrap();
    let parent = after_the_name.split_whitespace().nth(1).unwrap();
    parent.parse().unwrap()
}

#[test]
fn a_job_whose_minder_was_killed_is_unknown_and_never_taken_for_ended_or_absent() {
    let manager = Manager::stand_in();
    manager
        .os
        .start(&manager.spec("unminded", &["sleep", "5"]))
        .unwrap();
    let name = manager.name("unminded");
    let Observed::Running { pid, .. } = manager.os.observe(&name) else {
        panic!("not running");
    };
    let minder = parent_of(pid);
    let killed = std::process::Command::new("kill")
        .args(["-9", &minder.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    until("lost its minder", || {
        (!runs(&minder.to_string())).then_some(())
    });
    let seen = manager.os.observe(&name);
    assert!(
        matches!(&seen, Observed::Unknown { why } if why.contains("so how it ends is unknown")),
        "{seen:?}"
    );
}

#[test]
fn a_job_ends_once_the_folder_of_its_test_is_gone() {
    let manager = Manager::stand_in();
    manager
        .os
        .start(&manager.spec("left", &["sleep", "60"]))
        .unwrap();
    let Observed::Running { pid, .. } = manager.os.observe(&manager.name("left")) else {
        panic!("not running");
    };
    manager.dir.close().unwrap();
    until("ended with its test", || {
        (!runs(&pid.to_string())).then_some(())
    });
}

#[test]
fn a_fence_or_a_user_service_is_refused_by_a_message_that_names_the_real_one() {
    let manager = Manager::stand_in();
    let mut fenced = manager.spec("fenced", &["true"]);
    fenced.sandbox = Some(Sandbox {
        hidden: vec![PathBuf::from("/home")],
        writable: Vec::new(),
        read_only: Vec::new(),
    });
    for refused in [
        manager.os.start(&fenced).unwrap_err().to_string(),
        manager
            .os
            .start_service(&manager.name("keeper"), false)
            .unwrap_err()
            .to_string(),
    ] {
        assert!(refused.contains("World::on_real_systemd"), "{refused}");
    }
}

#[test]
fn keep_the_terminal_master_out_of_child_processes() {
    let master = test_services::terminal_master().unwrap();
    let flags = rustix::io::fcntl_getfd(&master).unwrap();
    assert!(
        flags.contains(rustix::io::FdFlags::CLOEXEC),
        "set close-on-exec when opening a terminal"
    );
}
