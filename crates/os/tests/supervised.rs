#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::Duration;

use os::{How, JobName, JobSpec, Observed, Os, Sandbox, StartError, Supervised};
use rustix::process::{Pid, Signal, getpgid, getsid, kill_process, kill_process_group};
use support::{Runner, until_output};
use test_services::command_in_world;

type Unit = support::Unit<Supervised>;

const STARTS_A_JOB_IN: &str = "WF_TEST_STARTS_A_JOB_IN";
const STARTS_IT_NAMED: &str = "WF_TEST_STARTS_A_JOB_NAMED";
const STARTS_THE_SCRIPT: &str = "WF_TEST_STARTS_THE_SCRIPT";
const STARTED: &str = "the job was started";
const COUNTS: &str = "n=0; while :; do n=$((n+1)); echo tick-$n; sleep 0.1; done";

#[test]
fn a_process_made_only_to_start_a_job_for_the_test_that_kills_it() {
    let Some(dir) = std::env::var_os(STARTS_A_JOB_IN) else {
        return;
    };
    let unit = std::mem::ManuallyDrop::new(Unit {
        os: Supervised::apart_in(Path::new(&dir)),
        name: JobName::new(std::env::var(STARTS_IT_NAMED).unwrap()).unwrap(),
        dir: tempfile::tempdir_in(&dir).unwrap(),
    });
    let script = std::env::var(STARTS_THE_SCRIPT).unwrap_or_else(|_| String::from(COUNTS));
    let spec = JobSpec {
        dir: dir.clone().into(),
        output: Path::new(&dir).join("job.out"),
        ..unit.spec(&["sh", "-c", &script])
    };
    unit.os.start(&spec).unwrap();
    println!("\n{STARTED}");
    std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
}

fn started_by_another_process(unit: &Unit) -> Child {
    let mut starter = command_in_world(std::env::args_os().next().unwrap(), unit.dir.path())
        .args([
            "--exact",
            "a_process_made_only_to_start_a_job_for_the_test_that_kills_it",
            "--nocapture",
        ])
        .env(STARTS_A_JOB_IN, unit.dir.path())
        .env(STARTS_IT_NAMED, unit.name.as_str())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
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
    let declared = JobSpec {
        memory_needed: Some(1 << 30),
        ..asked()
    };
    let slotted = JobSpec {
        slots: vec![String::from("heavy")],
        ..asked()
    };
    for (spec, says) in [
        (capped, "memory cap"),
        (declared, "memory a job declared"),
        (slotted, "slot"),
    ] {
        let refused = unit.os.start(&spec).unwrap_err();
        assert!(
            matches!(&refused, StartError::Refused { message, .. } if message.contains(says)),
            "{refused:?}"
        );
    }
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

fn killed_supervisor_of(unit: &Unit) -> Pid {
    let job = pid_of(&unit.observe());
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

const LEAVES_TWO_IN_A_SESSION_OF_THEIR_OWN: &str =
    "(setsid sh -c 'sleep 300 & echo left-$!; echo left-$$; exec sleep 300' &)";
const WAITS_FOR_BOTH: &str =
    test_services::wait_in_sh!(until "[ $(grep -c left- job.out) = 2 ]", "both to say their pids");

fn started_leaving_two(unit: &Unit, then: &str) -> Vec<u32> {
    let script = format!("{LEAVES_TWO_IN_A_SESSION_OF_THEIR_OWN}; {WAITS_FOR_BOTH}; {then}");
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
    let script = format!("(setsid sh -c '{ignores}' &); exec sleep 300");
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
    let leaves_one =
        "(setsid sh -c 'echo left-$$; exec sleep 300' &); echo left-$$; exec sleep 300";
    for (name, value) in [
        (STARTS_A_JOB_IN, outer.dir.path().to_str().unwrap()),
        (STARTS_IT_NAMED, inner.name.as_str()),
        (STARTS_THE_SCRIPT, leaves_one),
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
        let script =
            format!("setsid sh -c 'sleep 0.0{after_ms}; sleep 300 & echo left-$!; exit' &");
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
