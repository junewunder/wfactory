#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use jobs::{
    Basis, CALLER_STOPPED_ASKING, CountsFiles, DEFAULT_MEMORY_SETTLE, DEFAULT_ROOM_POLL, Ended,
    Error, FIRST_IN_LINE_POLL, FOLLOWED_EVENT, FOLLOWING_LAPSES, FOUND_ROOM_EVENT, Job, JobId,
    Jobs, LAUNCHED_EVENT, LEFT_WITHOUT_ROOM_EVENT, MAX_ROOM_POLL, MEMORY_HOLD_EVENT, NoRoom,
    PLACE_IN_LINE_EVENT, PLACE_LASTS_UNHEARD, Promise, REFUSED_EVENT, ROOM_LOG_EVERY, Request,
    Room, SEEN_EVENT, WAIT_HEARD_WITHIN, WAITS_FOR_ROOM_EVENT, WaitForRoom, bytes_in_words,
    margin_for, memory_minute,
};
use machines::Machine;
use machines::job::State;
use machines::room_wait;
use os::{
    Admission, Cores, EarlierPeak, End, ForgetError, HeldPeak, How, InLine, InUse, JobName,
    JobSpec, LaunchLimits, Memory, MemoryPressure, NotAdmitted, Observed, Os, Promised, ReadLimits,
    Reserved, StartError, Supervised, Systemd, Unreachable, WithFiles,
};
use store::Store;
use test_services::{AnotherLooksFirst, Call, Scripted, command_in_world};
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use uuid::Uuid;

const STORE_ID: u128 = 0x0190_0000_0000_7000_8000_0000_c0ff_ee01;
const PREFIX: &str = "wf-c0ffee01-";

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Fixture {
    dir: tempfile::TempDir,
    os: Scripted,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture {
            dir: tempfile::tempdir().unwrap(),
            os: Scripted::new(),
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("state.db")
    }

    fn store(&self) -> Store {
        Store::open(&self.path(), Uuid::from_u128(STORE_ID)).unwrap()
    }

    fn request(&self) -> Request {
        Request {
            merge_check: false,
            sandbox: None,
            command: vec![String::from("make"), String::from("check")],
            dir: PathBuf::from("/work"),
            env: BTreeMap::from([
                (String::from("PATH"), String::from("/usr/bin")),
                (String::from("TOKEN"), String::from("hunter2")),
            ]),
            output_dir: self.dir.path().join("jobs"),
            memory_max: Some(1 << 30),
            memory_needed: None,
            slots: Vec::new(),
            stop_timeout: Duration::from_secs(10),
            time_limit: None,
            tag: None,
        }
    }

    fn needing(&self, gib: u64) -> Request {
        Request {
            memory_needed: Some(gib << 30),
            ..self.request()
        }
    }

    fn count(&self, sql: &str) -> i64 {
        rusqlite::Connection::open(self.path())
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    fn transitions(&self) -> i64 {
        self.count("SELECT count(*) FROM transition WHERE machine = 'job'")
    }
}

fn ended(how: How, second: i64) -> Observed {
    Observed::Ended(End {
        how,
        ended_at: Some(at(second)),
        memory_peak: Some(2048),
        cpu_ns: Some(99),
        timed_out: false,
        asleep: None,
    })
}

fn steps(jobs: &Jobs<'_>, id: JobId) -> Vec<(String, String, String, String)> {
    jobs.show(id)
        .unwrap()
        .1
        .into_iter()
        .map(|row| (row.from, row.event, row.to, row.note))
        .collect()
}

fn step(from: &str, event: &str, to: &str, note: &str) -> (String, String, String, String) {
    (from.into(), event.into(), to.into(), note.into())
}

#[test]
fn the_happy_path_runs_launching_running_exited_and_forgets_once() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    assert_eq!(jobs.prefix(), PREFIX);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    assert_eq!(job.state, State::Launching);
    assert_eq!(job.name.as_str(), format!("{PREFIX}1"));
    assert_eq!(job.launched_at, at(0));
    let started: Vec<JobSpec> = fixture.os.starts();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].name, job.name);
    assert_eq!(started[0].env["TOKEN"], "hunter2");
    assert_eq!(
        started[0].output,
        fixture.dir.path().join("jobs").join("1.out")
    );

    fixture.os.set(
        &job.name,
        Observed::Running {
            pid: 42,
            memory_in_use: None,
        },
    );
    assert_eq!(jobs.observe(job.id, at(1)).unwrap().state, State::Running);
    assert_eq!(jobs.observe(job.id, at(2)).unwrap().state, State::Running);
    fixture.os.set(&job.name, ended(How::Exited { code: 0 }, 5));
    let done = jobs.observe(job.id, at(6)).unwrap();
    assert_eq!(done.state, State::Exited);
    assert_eq!(done.ended_at, Some(at(5)));
    let ending = done.ending.clone().unwrap();
    assert_eq!(ending.ended, Ended::Exited { code: 0 });
    assert!(ending.succeeded());
    assert_eq!((ending.memory_peak, ending.cpu_ns), (Some(2048), Some(99)));
    assert_eq!(
        steps(&jobs, job.id),
        vec![
            step("launching", "started", "running", "running as pid 42"),
            step("running", "exited", "exited", "exit code 0"),
        ]
    );
    let calls_before = fixture.os.calls().len();
    assert_eq!(jobs.observe(job.id, at(7)).unwrap(), done);
    assert_eq!(fixture.os.calls().len(), calls_before);
    assert_eq!(fixture.os.forgets(), vec![job.name.clone()]);
    let (shown, _) = jobs.show(job.id).unwrap();
    assert_eq!(shown, done);
    assert_eq!(
        fixture.count("SELECT count(*) FROM job WHERE ending = '{\"how\":\"exited\",\"code\":0,\"memory_peak\":2048,\"cpu_ns\":99}'"),
        1
    );
}

#[test]
fn temporary_folders_belong_to_one_job_until_even_another_observer_sees_it_end() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut request = fixture.request();
    request.env.insert("TMPDIR".into(), "/tmp".into());
    let start = |store: &mut Store| {
        let job = Jobs::new(store, &fixture.os)
            .with_own_tmpdir(true)
            .launch(&request, "owner", at(0))
            .unwrap();
        let dir = PathBuf::from(&fixture.os.starts().last().unwrap().env["TMPDIR"]);
        assert!(
            dir.is_dir() && !dir.starts_with("/tmp"),
            "make a private TMPDIR outside /tmp before launch"
        );
        std::fs::write(dir.join("held"), "still here").unwrap();
        (job, dir)
    };
    let (first, one) = start(&mut store);
    let (second, two) = start(&mut store);
    assert_ne!(one, two, "give each job its own TMPDIR");
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture
        .os
        .set(&first.name, ended(How::Exited { code: 1 }, 1));
    jobs.observe(first.id, at(2)).unwrap();
    assert!(
        !one.exists() && two.join("held").exists(),
        "remove only the ended job's TMPDIR"
    );
    fixture
        .os
        .set(&second.name, ended(How::Exited { code: 0 }, 2));
    jobs.observe(second.id, at(3)).unwrap();
    assert!(!two.exists(), "remove TMPDIR also after success");
}

#[test]
fn ending_unseen_jobs_in_a_copy_leaves_the_running_jobs_temporary_folder_alone() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_own_tmpdir(true);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(&job.name, running_using(None));
    assert_eq!(jobs.observe(job.id, at(1)).unwrap().state, State::Running);
    let dir = PathBuf::from(&fixture.os.starts()[0].env["TMPDIR"]);
    let held = dir.join("held");
    std::fs::write(&held, "in use").unwrap();

    let backup = fixture.dir.path().join("backup.db");
    store::copy_to(&fixture.path(), &backup).unwrap();
    let mut copy = Store::open(&backup, Uuid::from_u128(STORE_ID)).unwrap();
    let lost = Jobs::new(&mut copy, &fixture.os)
        .end_unseen("restored", at(2))
        .unwrap();
    assert_eq!(lost.len(), 1);
    assert_eq!((lost[0].id, lost[0].state), (job.id, State::Lost));
    assert!(fixture.os.forgets().is_empty());
    assert!(
        held.exists(),
        "leave the original job's TMPDIR in place when restoring a copy"
    );

    fixture.os.set(&job.name, ended(How::Exited { code: 0 }, 3));
    assert_eq!(jobs.observe(job.id, at(4)).unwrap().state, State::Exited);
    assert!(!dir.exists(), "remove TMPDIR when the original job ends");
}

#[test]
fn a_fast_job_seen_ended_while_launching_goes_straight_to_exited() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(&job.name, ended(How::Exited { code: 3 }, 1));
    let done = jobs.observe(job.id, at(2)).unwrap();
    assert_eq!(done.state, State::Exited);
    assert_eq!(done.ending.unwrap().ended, Ended::Exited { code: 3 });
    assert_eq!(
        steps(&jobs, job.id),
        vec![step("launching", "exited", "exited", "exit code 3")]
    );
}

#[test]
fn a_signal_is_exited_with_the_signal_in_its_ending() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(
        &job.name,
        Observed::Running {
            pid: 1,
            memory_in_use: None,
        },
    );
    jobs.observe(job.id, at(1)).unwrap();
    fixture
        .os
        .set(&job.name, ended(How::Signaled { signal: 9 }, 2));
    let done = jobs.observe(job.id, at(3)).unwrap();
    assert_eq!(done.state, State::Exited);
    assert_eq!(done.ending.unwrap().ended, Ended::Signaled { signal: 9 });
    assert_eq!(steps(&jobs, job.id)[1].3, "signal 9");
}

fn timed_out(how: How, second: i64) -> Observed {
    let Observed::Ended(end) = ended(how, second) else {
        unreachable!()
    };
    Observed::Ended(os::End {
        timed_out: true,
        ..end
    })
}

#[test]
fn a_job_with_a_limit_carries_it_to_the_os_and_the_os_stopping_it_there_reads_as_past_its_limit() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let limit = jiff::SignedDuration::from_mins(5);
    let request = Request {
        time_limit: Some(limit),
        ..fixture.request()
    };
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&request, "owner", at(0)).unwrap();
    assert_eq!(
        fixture.os.starts()[0].time_limit,
        Some(Duration::from_secs(300))
    );
    assert_eq!(job.spec.time_limit, Some(limit));
    fixture.os.set(
        &job.name,
        Observed::Running {
            pid: 1,
            memory_in_use: None,
        },
    );
    jobs.observe(job.id, at(1)).unwrap();
    fixture
        .os
        .set(&job.name, timed_out(How::Signaled { signal: 15 }, 300));
    let done = jobs.observe(job.id, at(301)).unwrap();
    assert_eq!(done.state, State::Stopped);
    assert_eq!(done.ending.unwrap().ended, Ended::Stopped);
    assert_eq!(
        steps(&jobs, job.id)[1],
        step(
            "running",
            "past_its_limit",
            "stopped",
            "the OS stopped it at its limit of 5m"
        )
    );
    drop(jobs);
    assert_eq!(
        jobs::stopped_past_limit(store.sql().unwrap(), job.id).unwrap(),
        Some(limit)
    );
}

fn ended_after_sleeping(second: i64, asleep: u64, timed_out: bool) -> Observed {
    Observed::Ended(End {
        how: How::Exited { code: 0 },
        ended_at: Some(at(second)),
        memory_peak: None,
        cpu_ns: None,
        timed_out,
        asleep: Some(Duration::from_secs(asleep)),
    })
}

#[test]
fn a_job_is_as_long_as_the_machine_was_awake_for_it() {
    const HOUR: i64 = 3600;
    let minutes = SignedDuration::from_mins;
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let request = Request {
        time_limit: Some(minutes(10)),
        ..fixture.request()
    };
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&request, "owner", at(0)).unwrap();
    let running = Observed::Running {
        pid: 7,
        memory_in_use: None,
    };
    fixture.os.set(&job.name, running);
    fixture
        .os
        .set_asleep(&job.name, Duration::from_secs(8 * 3600));
    let end = 8 * HOUR + 8 * 60;
    let job = jobs.observe(job.id, at(end)).unwrap();
    assert_eq!(jobs.ran_so_far(&job, at(end)), minutes(8));
    fixture
        .os
        .set(&job.name, ended_after_sleeping(end, 8 * 3600, false));
    let done = jobs.observe(job.id, at(end)).unwrap();
    assert!(done.ending.as_ref().unwrap().succeeded());
    assert_eq!(done.ran(), Some(minutes(8)));
    assert_eq!(done.asleep_in_all(), SignedDuration::from_hours(8));

    let next = jobs.launch(&request, "owner", at(end)).unwrap();
    assert_eq!(
        jobs.lengths_of_good_runs_before(&next).unwrap(),
        [minutes(8)]
    );
    fixture.count(
        "UPDATE job SET ending = json_remove(ending, '$.asleep_ms') WHERE id = 1 RETURNING id",
    );
    let stored_before = jobs.show(done.id).unwrap().0;
    assert_eq!(stored_before.asleep_in_all(), SignedDuration::ZERO);
    assert_eq!(stored_before.ran(), Some(minutes(8 * 60 + 8)));
}

#[test]
fn a_clock_set_back_gives_no_negative_length_and_hides_no_limit_the_runner_kept() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let request = Request {
        time_limit: Some(SignedDuration::from_mins(10)),
        ..fixture.request()
    };
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    for (timed_out, passed) in [(false, true), (true, false)] {
        let job = jobs.launch(&request, "owner", at(7200)).unwrap();
        fixture
            .os
            .set(&job.name, ended_after_sleeping(4080, 0, timed_out));
        let done = jobs.observe(job.id, at(4080)).unwrap();
        assert_eq!(done.ran(), Some(SignedDuration::ZERO));
        assert_eq!(done.ending.unwrap().succeeded(), passed);
    }
    let next = jobs.launch(&request, "owner", at(7200)).unwrap();
    assert_eq!(
        jobs.lengths_of_good_runs_before(&next).unwrap(),
        [SignedDuration::ZERO]
    );
}

#[test]
fn an_outside_stop_that_timed_out_before_the_limit_is_an_ordinary_exit_not_past_its_limit() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let request = Request {
        time_limit: Some(jiff::SignedDuration::from_mins(5)),
        ..fixture.request()
    };
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&request, "owner", at(0)).unwrap();
    fixture.os.set(
        &job.name,
        Observed::Running {
            pid: 1,
            memory_in_use: None,
        },
    );
    jobs.observe(job.id, at(1)).unwrap();
    fixture
        .os
        .set(&job.name, timed_out(How::Signaled { signal: 9 }, 60));
    let done = jobs.observe(job.id, at(61)).unwrap();
    assert_eq!(done.state, State::Exited);
    assert_eq!(done.ending.unwrap().ended, Ended::Signaled { signal: 9 });
    drop(jobs);
    assert_eq!(
        jobs::stopped_past_limit(store.sql().unwrap(), job.id).unwrap(),
        None
    );
}

#[test]
fn a_timeout_on_a_job_with_no_limit_is_an_ordinary_exit() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    assert_eq!(fixture.os.starts()[0].time_limit, None);
    fixture.os.set(
        &job.name,
        Observed::Running {
            pid: 1,
            memory_in_use: None,
        },
    );
    jobs.observe(job.id, at(1)).unwrap();
    fixture
        .os
        .set(&job.name, timed_out(How::Signaled { signal: 6 }, 2));
    let done = jobs.observe(job.id, at(3)).unwrap();
    assert_eq!(done.state, State::Exited);
    drop(jobs);
    assert_eq!(
        jobs::stopped_past_limit(store.sql().unwrap(), job.id).unwrap(),
        None
    );
}

#[test]
fn a_start_the_os_refuses_is_lost_with_the_error() {
    let fixture = Fixture::new();
    fixture.os.fail_start(StartError::Refused {
        runner: os::SERVICE_MANAGER,
        name: JobName::new(format!("{PREFIX}1")).unwrap(),
        message: String::from("no such directory"),
    });
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_own_tmpdir(true);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    assert_eq!(job.state, State::Lost);
    let dir = PathBuf::from(&fixture.os.starts()[0].env["TMPDIR"]);
    assert!(
        !dir.exists(),
        "remove the temporary folder when the OS refuses to start the job"
    );
    let Ended::Lost { why } = job.ending.unwrap().ended else {
        panic!("not lost");
    };
    assert!(why.starts_with("launch_failed: "), "{why}");
    assert!(why.contains("no such directory"), "{why}");
    assert_eq!(job.ended_at, Some(at(0)));
    let history = steps(&jobs, job.id);
    assert_eq!(history.len(), 1);
    assert_eq!(
        (history[0].1.as_str(), history[0].2.as_str()),
        ("launch_failed", "lost")
    );
    assert_eq!(fixture.os.forgets(), vec![job.name]);
}

const GIVES_UP: Duration = Duration::from_millis(300);
const WAITS_FOR_A_FAKE_THAT_ANSWERS: Duration = Duration::from_secs(60);

struct StallingManager {
    fixture: Fixture,
    limits: LaunchLimits,
    reads: ReadLimits,
}

impl StallingManager {
    fn new(systemd_run: &str, systemctl: &str) -> StallingManager {
        let fixture = Fixture::new();
        for (name, body) in [("systemd-run", systemd_run), ("systemctl", systemctl)] {
            let script = format!(
                "#!/bin/sh\ncd '{}'\nstalls() {{ exec sleep 60; }}\n{body}\n",
                fixture.dir.path().display()
            );
            os::write_program(fixture.dir.path().join(name), script).unwrap();
        }
        StallingManager {
            fixture,
            limits: LaunchLimits {
                first_try: GIVES_UP,
                look: WAITS_FOR_A_FAKE_THAT_ANSWERS,
                second_try: WAITS_FOR_A_FAKE_THAT_ANSWERS,
            },
            reads: ReadLimits {
                first_try: GIVES_UP,
                second_try: WAITS_FOR_A_FAKE_THAT_ANSWERS,
            },
        }
    }

    fn os(&self) -> Systemd {
        let dir = self.fixture.dir.path();
        Systemd::new()
            .with_systemd_run(dir.join("systemd-run"))
            .with_systemctl(dir.join("systemctl"))
            .admitting_apart_in(dir)
            .with_limit(self.limits.look)
            .with_launch_limits(self.limits)
    }

    fn launches_after_reading_the_running_jobs(
        &self,
        then: impl FnOnce(&mut Jobs<'_>, Result<Job, Error>),
    ) {
        let os = self.os().with_read_limits(self.reads);
        let mut store = self.fixture.store();
        let mut jobs = Jobs::new(&mut store, &os);
        let launched = jobs.launch(&self.fixture.taking(&["heavy"]), "owner", at(0));
        then(&mut jobs, launched);
    }

    fn reads_of_the_running_jobs(&self) -> usize {
        self.lines_of("asked")
    }

    fn launches(&self, then: impl FnOnce(&mut Jobs<'_>, Job)) -> Fields {
        let os = self.os();
        let capture = Capture::default();
        let mut store = self.fixture.store();
        let mut jobs = Jobs::new(&mut store, &os);
        let request = Request {
            stop_timeout: GIVES_UP,
            ..self.fixture.request()
        };
        let job = test_log::captured_by(capture.clone(), || {
            jobs.launch(&request, "owner", at(0)).unwrap()
        });
        then(&mut jobs, job);
        let logged = capture.named("os.launch");
        assert_eq!(logged.len(), 1, "{logged:?}");
        logged[0].clone()
    }

    fn has(&self, file: &str) -> bool {
        self.fixture.dir.path().join(file).exists()
    }

    fn jobs_started(&self) -> usize {
        self.lines_of("started")
    }

    fn lines_of(&self, file: &str) -> usize {
        std::fs::read_to_string(self.fixture.dir.path().join(file))
            .unwrap_or_default()
            .lines()
            .count()
    }
}

const SHOWS_IT_RUNNING: &str = "echo 'LoadState=loaded
ActiveState=active
SubState=running
Result=success
ExecMainStatus=0
ExecMainCode=0
MainPID=7'";

fn is_followed(jobs: &mut Jobs<'_>, job: &Job) {
    assert_eq!(job.state, State::Launching, "{:?}", job.ending);
    assert_eq!(
        jobs.observe(job.id, at(1)).unwrap().state,
        State::Running,
        "a job whose launch was answered late is followed as any other"
    );
}

fn went_unanswered(fixture: &Fixture, job: &Job) -> bool {
    jobs::launch_went_unanswered(fixture.store().sql().unwrap(), job.id).unwrap()
}

fn lost_because(job: &Job) -> &str {
    assert_eq!(job.state, State::Lost);
    match &job.ending.as_ref().unwrap().ended {
        Ended::Lost { why } => why,
        other => panic!("not lost: {other:?}"),
    }
}

#[test]
fn a_launch_with_no_answer_whose_job_did_start_is_followed_and_never_launched_again() {
    let manager = StallingManager::new(
        "[ -e looked ] && touch launched-twice\nstalls",
        &format!("touch looked\n{SHOWS_IT_RUNNING}"),
    );
    let logged = manager.launches(|jobs, job| is_followed(jobs, &job));
    assert!(!manager.has("launched-twice"));
    assert_eq!(
        (&*logged["tries"], &*logged["ended"]),
        ("1", "found_by_name")
    );
    let took: u128 = logged["took_ms"].parse().unwrap();
    assert!(took >= GIVES_UP.as_millis(), "{logged:?}");
}

#[test]
fn a_launch_with_no_answer_whose_job_is_not_there_is_launched_once_more_and_one_job_runs() {
    let manager = StallingManager::new(
        "[ -e looked ] || stalls\necho \"$3\" >> started",
        &format!(
            "touch looked\nif [ -e started ]; then {SHOWS_IT_RUNNING}; else echo LoadState=not-found; fi"
        ),
    );
    let logged = manager.launches(|jobs, job| is_followed(jobs, &job));
    assert_eq!(manager.jobs_started(), 1);
    assert_eq!((&*logged["tries"], &*logged["ended"]), ("2", "answered"));
}

#[test]
fn a_first_launch_that_gets_through_after_the_look_is_the_one_job_and_the_second_is_refused() {
    let manager = StallingManager::new(
        "[ -e looked ] || stalls\necho \"$3\" >> started\necho \"Unit $3.service was already loaded or has a fragment file.\" >&2\nexit 1",
        &format!(
            "touch looked\nif [ -e started ]; then {SHOWS_IT_RUNNING}; else echo LoadState=not-found; fi"
        ),
    );
    let logged = manager.launches(|jobs, job| is_followed(jobs, &job));
    assert_eq!(manager.jobs_started(), 1);
    assert_eq!(
        (&*logged["tries"], &*logged["ended"]),
        ("2", "found_by_name")
    );
}

#[test]
fn a_second_launch_the_manager_refuses_is_lost_with_its_words() {
    let manager = StallingManager::new(
        "[ -e looked ] || stalls\necho 'no such directory' >&2\nexit 1",
        "touch looked\necho LoadState=not-found",
    );
    let logged = manager.launches(|_, job| {
        let why = lost_because(&job);
        assert!(why.starts_with("launch_failed: "), "{why}");
        assert!(why.contains("no such directory"), "{why}");
        assert!(
            !went_unanswered(&manager.fixture, &job),
            "a refusal is an answer"
        );
    });
    assert_eq!((&*logged["tries"], &*logged["ended"]), ("2", "refused"));
}

#[test]
fn a_manager_that_never_answers_ends_in_launch_failed_after_one_try_and_one_look() {
    let mut manager = StallingManager::new("stalls", "stalls");
    manager.limits = LaunchLimits::each(GIVES_UP);
    let logged = manager.launches(|jobs, job| {
        let why = lost_because(&job);
        assert!(
            why.starts_with("launch_failed: the service manager could not be asked: "),
            "{why}"
        );
        assert!(why.contains("no answer"), "{why}");
        assert_eq!(steps(jobs, job.id)[0].1, "launch_failed");
        assert!(went_unanswered(&manager.fixture, &job));
    });
    assert_eq!((&*logged["tries"], &*logged["ended"]), ("1", "unreachable"));
}

#[test]
fn a_manager_that_answers_looks_but_no_launch_ends_in_launch_failed_after_two_tries() {
    let mut manager = StallingManager::new("stalls", "echo LoadState=not-found");
    manager.limits.second_try = GIVES_UP;
    let logged = manager.launches(|_, job| {
        let why = lost_because(&job);
        assert!(why.starts_with("launch_failed: "), "{why}");
        assert!(why.contains("tried twice"), "{why}");
        assert!(went_unanswered(&manager.fixture, &job));
    });
    assert_eq!((&*logged["tries"], &*logged["ended"]), ("2", "unreachable"));
}

const STARTS_IT: &str = "echo \"$3\" >> started";

fn asked_for_the_running_jobs(answers: &str) -> String {
    format!(
        "case \"$*\" in *'*.service') echo asked >> asked; {answers};; esac\n{SHOWS_IT_RUNNING}"
    )
}

#[test]
fn a_launch_goes_ahead_after_a_stall_while_the_running_jobs_are_read() {
    let manager = StallingManager::new(
        STARTS_IT,
        &asked_for_the_running_jobs("[ $(wc -l < asked) -gt 1 ] || stalls; exit 0"),
    );
    manager.launches_after_reading_the_running_jobs(|jobs, launched| {
        is_followed(jobs, &launched.unwrap());
    });
    assert_eq!(manager.reads_of_the_running_jobs(), 2);
    assert_eq!(manager.jobs_started(), 1);
}

#[test]
fn a_launch_whose_read_of_the_running_jobs_got_no_answer_says_so_and_not_that_there_is_no_room() {
    let mut manager = StallingManager::new(STARTS_IT, &asked_for_the_running_jobs("stalls"));
    manager.reads = ReadLimits::each(GIVES_UP);
    manager.launches_after_reading_the_running_jobs(|_, launched| {
        let said = no_room(launched).to_string();
        assert!(
            said.contains("the service manager did not answer: ") && said.contains("no answer"),
            "{said}"
        );
        assert!(!said.contains("no room"), "{said}");
    });
    assert_eq!(manager.reads_of_the_running_jobs(), 2);
    assert_eq!(manager.jobs_started(), 0);
}

#[test]
fn a_launching_job_systemd_has_not_started_yet_is_left_launching_quietly_until_the_timeout() {
    let fixture = Fixture::new();
    let capture = Capture::default();
    let mut store = fixture.store();
    let job = Jobs::new(&mut store, &fixture.os)
        .launch(&fixture.request(), "keeper", at(0))
        .unwrap();
    fixture.os.set(&job.name, Observed::NotStarted);
    test_log::captured_by(capture.clone(), || {
        let mut sibling = Jobs::new(&mut store, &fixture.os);
        for second in [0, 10, 30] {
            assert_eq!(
                sibling.observe(job.id, at(second)).unwrap().state,
                State::Launching
            );
        }
        assert_eq!(sibling.observe(job.id, at(31)).unwrap().state, State::Lost);
    });
    assert!(capture.named("job.unknown").is_empty());
}

#[test]
fn a_job_that_never_appears_stays_launching_until_the_timeout_then_is_lost() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(&job.name, Observed::Absent);
    for second in [1, 10, 30] {
        assert_eq!(
            jobs.observe(job.id, at(second)).unwrap().state,
            State::Launching
        );
    }
    fixture.os.set(&job.name, Observed::Starting);
    assert_eq!(
        jobs.observe(job.id, at(30)).unwrap().state,
        State::Launching
    );
    assert_eq!(fixture.transitions(), 0);
    fixture.os.set(&job.name, Observed::Absent);
    let lost = jobs.observe(job.id, at(31)).unwrap();
    assert_eq!(lost.state, State::Lost);
    assert_eq!(
        lost.ending.unwrap().ended,
        Ended::Lost {
            why: String::from("launch_timed_out")
        }
    );
    assert_eq!(
        steps(&jobs, job.id),
        vec![step(
            "launching",
            "launch_timed_out",
            "lost",
            "no start within 30s"
        )]
    );
    assert!(went_unanswered(&fixture, &job));
}

#[test]
fn unknown_in_each_live_state_changes_nothing_and_writes_no_transition() {
    let fixture = Fixture::new();
    let capture = Capture::default();
    test_log::captured_by(capture.clone(), || {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let unknown = || Observed::Unknown {
            why: String::from("systemctl gave no answer within 5s"),
        };
        let launching = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        let running = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        let stopping = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        fixture.os.set(
            &running.name,
            Observed::Running {
                pid: 2,
                memory_in_use: None,
            },
        );
        fixture.os.set(
            &stopping.name,
            Observed::Running {
                pid: 3,
                memory_in_use: None,
            },
        );
        jobs.observe(running.id, at(1)).unwrap();
        jobs.observe(stopping.id, at(1)).unwrap();
        jobs.stop(stopping.id, "owner", "", at(1)).unwrap();
        let before: Vec<Job> = jobs.list(None).unwrap();
        let transitions = fixture.transitions();
        for job in [&launching, &running, &stopping] {
            fixture.os.set(&job.name, unknown());
        }
        for second in [2, 100, 1000] {
            jobs.observe_all(at(second)).unwrap();
        }
        assert_eq!(jobs.list(None).unwrap(), before);
        assert_eq!(fixture.transitions(), transitions);
        let states: Vec<State> = before.iter().map(|job| job.state).collect();
        assert_eq!(
            states,
            vec![State::Launching, State::Running, State::Stopping]
        );
    });
    let unknowns = capture.named("job.unknown");
    assert_eq!(unknowns.len(), 9);
    assert_eq!(unknowns[0]["why"], "systemctl gave no answer within 5s");
    assert_eq!(unknowns[0]["name"], format!("{PREFIX}1"));
}

#[test]
fn a_job_of_the_other_runner_is_never_asked_after_nor_lost_and_its_own_runner_follows_it_again() {
    let fixture = Fixture::new();
    let other = Scripted::called(os::JOB_SUPERVISOR);
    let mut store = fixture.store();
    let job = Jobs::new(&mut store, &fixture.os)
        .launch(&fixture.request(), "owner", at(0))
        .unwrap();
    let mut jobs = Jobs::new(&mut store, &other);
    for second in [1, 1000] {
        let observed = jobs.observe(job.id, at(second)).unwrap();
        assert_eq!(observed.state, State::Launching);
    }
    let under = jobs.under_another_runner(&job).unwrap();
    assert_eq!(
        (under.started_under.as_str(), under.in_use),
        ("systemd", "supervisor")
    );
    let refused = jobs.stop_or_refuse(job.id, "owner", "", at(2)).unwrap_err();
    assert!(matches!(refused, Error::UnderAnotherRunner { .. }));
    let asked = other.calls().into_iter().any(|call| match call {
        Call::Observe(name) | Call::Stop(name) => name == job.name,
        _ => false,
    });
    assert!(!asked, "{:?}", other.calls());

    let mut jobs = Jobs::new(&mut store, &fixture.os);
    assert_eq!(jobs.under_another_runner(&job), None);
    fixture.os.set(&job.name, ended(How::Exited { code: 0 }, 3));
    let followed = jobs.observe(job.id, at(3)).unwrap();
    assert_eq!(followed.state, State::Exited);
}

#[test]
fn a_job_from_before_jobs_named_their_runner_was_started_by_the_usual_one_of_its_system() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    Jobs::new(&mut store, &fixture.os)
        .launch(&fixture.request(), "owner", at(0))
        .unwrap();
    rusqlite::Connection::open(fixture.path())
        .unwrap()
        .execute("UPDATE job SET spec = json_remove(spec, '$.runner')", [])
        .unwrap();
    let old = Jobs::new(&mut store, &fixture.os)
        .list(None)
        .unwrap()
        .remove(0);
    assert_eq!(old.spec.runner, None);
    let usual = os::RunnerKind::usual_on(os::System::HERE);
    assert_eq!(old.started_under(), usual.in_a_word());
}

#[test]
fn absent_while_running_is_vanished_and_lost() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(
        &job.name,
        Observed::Running {
            pid: 5,
            memory_in_use: None,
        },
    );
    jobs.observe(job.id, at(1)).unwrap();
    fixture.os.set(&job.name, Observed::Absent);
    let lost = jobs.observe(job.id, at(2)).unwrap();
    assert_eq!(lost.state, State::Lost);
    assert_eq!(
        lost.ending.unwrap().ended,
        Ended::Lost {
            why: String::from("vanished")
        }
    );
    assert_eq!(lost.ended_at, Some(at(2)));
    assert_eq!(steps(&jobs, job.id)[1].3, "not found");
}

#[test]
fn a_job_whose_end_nobody_saw_is_lost_and_says_so_and_is_never_taken_for_one_that_did_not_start() {
    let why = String::from("nobody saw how it ended");
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    let unseen = Observed::Lost { why: why.clone() };
    fixture.os.set(&job.name, unseen);
    let started = jobs.observe(job.id, at(100)).unwrap();
    assert_eq!(started.state, State::Running);
    let lost = jobs.observe(job.id, at(101)).unwrap();
    assert_eq!(lost.state, State::Lost);
    assert_eq!(lost.ending.unwrap().ended, Ended::Lost { why });
}

#[test]
fn out_of_memory_is_killed() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(
        &job.name,
        Observed::Running {
            pid: 5,
            memory_in_use: None,
        },
    );
    jobs.observe(job.id, at(1)).unwrap();
    fixture.os.set(&job.name, ended(How::OutOfMemory, 4));
    let killed = jobs.observe(job.id, at(5)).unwrap();
    assert_eq!(killed.state, State::Killed);
    assert_eq!(killed.ending.unwrap().ended, Ended::OutOfMemory);
    assert_eq!(
        steps(&jobs, job.id)[1],
        step("running", "oom", "killed", "out of memory")
    );
}

#[test]
fn stop_asks_again_while_the_job_is_there_and_ends_stopped_when_it_is_gone() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(
        &job.name,
        Observed::Running {
            pid: 5,
            memory_in_use: None,
        },
    );
    jobs.observe(job.id, at(1)).unwrap();
    let stopping = jobs.stop(job.id, "owner", "not needed", at(2)).unwrap().job;
    assert_eq!(stopping.state, State::Stopping);
    assert_eq!(fixture.os.stops(), vec![job.name.clone()]);
    assert_eq!(jobs.observe(job.id, at(3)).unwrap().state, State::Stopping);
    assert_eq!(fixture.os.stops().len(), 2);
    fixture.os.set(&job.name, Observed::Absent);
    let stopped = jobs.observe(job.id, at(4)).unwrap();
    assert_eq!(stopped.state, State::Stopped);
    assert_eq!(stopped.ending.unwrap().ended, Ended::Stopped);
    assert_eq!(
        steps(&jobs, job.id)[1..],
        [
            step("running", "stop", "stopping", "not needed"),
            step("stopping", "gone", "stopped", "not found"),
        ]
    );
    assert_eq!(fixture.os.forgets(), vec![job.name]);
}

#[test]
fn a_stop_the_os_cannot_hear_is_asked_again_on_the_next_observe() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(
        &job.name,
        Observed::Running {
            pid: 5,
            memory_in_use: None,
        },
    );
    jobs.observe(job.id, at(1)).unwrap();
    fixture.os.unreachable("bus jammed");
    let stopping = jobs.stop(job.id, "owner", "", at(2)).unwrap().job;
    assert_eq!(stopping.state, State::Stopping);
    fixture.os.reachable();
    assert_eq!(jobs.observe(job.id, at(3)).unwrap().state, State::Stopping);
    assert_eq!(fixture.os.stops().len(), 2);
    fixture
        .os
        .set(&job.name, ended(How::Signaled { signal: 15 }, 4));
    let stopped = jobs.observe(job.id, at(5)).unwrap();
    assert_eq!(stopped.state, State::Stopped);
    assert_eq!(stopped.ended_at, Some(at(4)));
    assert_eq!(stopped.ending.unwrap().memory_peak, Some(2048));
}

#[test]
fn stopping_a_job_that_ended_or_is_stopping_gives_it_as_recorded_and_refuses_only_the_owner() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(&job.name, ended(How::Exited { code: 0 }, 1));
    jobs.observe(job.id, at(1)).unwrap();
    let transitions = fixture.transitions();
    let after = jobs.stop(job.id, "lane", "", at(2)).unwrap();
    assert!(!after.asked);
    assert_eq!(after.job.state, State::Exited);
    assert_eq!(after.job.ending.unwrap().ended, Ended::Exited { code: 0 });
    let refused = jobs.stop_or_refuse(job.id, "owner", "", at(2)).unwrap_err();
    assert_eq!(
        refused.to_string(),
        format!(
            "job {} cannot be stopped: it already ended, exit code 0",
            job.id
        )
    );
    assert_eq!(fixture.transitions(), transitions);
    assert!(fixture.os.stops().is_empty());
    assert!(matches!(
        jobs.stop(JobId(99), "owner", "", at(2)),
        Err(Error::NoSuchJob(JobId(99)))
    ));
    let other = jobs.launch(&fixture.request(), "owner", at(3)).unwrap();
    let asked = jobs.stop_or_refuse(other.id, "owner", "", at(4)).unwrap();
    assert_eq!(asked.state, State::Stopping);
    let transitions = fixture.transitions();
    let after = jobs.stop(other.id, "lane", "", at(5)).unwrap();
    assert_eq!((after.asked, after.job.state), (false, State::Stopping));
    assert_eq!(
        jobs.stop_or_refuse(other.id, "owner", "", at(5))
            .unwrap_err()
            .to_string(),
        format!("job {} cannot be stopped: it is already stopping", other.id)
    );
    assert_eq!(fixture.transitions(), transitions);
    assert_eq!(fixture.os.stops(), [other.name]);
}

#[test]
fn sweep_forgets_orphans_and_final_leftovers_and_never_a_live_job() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let live = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    let done = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(
        &live.name,
        Observed::Running {
            pid: 5,
            memory_in_use: None,
        },
    );
    fixture
        .os
        .set(&done.name, ended(How::Exited { code: 0 }, 1));
    jobs.observe_all(at(1)).unwrap();
    fixture
        .os
        .set(&done.name, ended(How::Exited { code: 0 }, 1));
    let orphan = JobName::new(format!("{PREFIX}99")).unwrap();
    let elsewhere = JobName::new("wf-0badf00d-1").unwrap();
    fixture.os.set(
        &orphan,
        Observed::Running {
            pid: 6,
            memory_in_use: None,
        },
    );
    fixture.os.set(
        &elsewhere,
        Observed::Running {
            pid: 7,
            memory_in_use: None,
        },
    );
    let forgets_before = fixture.os.forgets().len();
    let swept: BTreeSet<JobName> = jobs.sweep().unwrap().into_iter().collect();
    assert_eq!(swept, BTreeSet::from([orphan.clone(), done.name.clone()]));
    let forgotten = fixture.os.forgets()[forgets_before..].to_vec();
    assert!(!forgotten.contains(&live.name));
    assert!(!forgotten.contains(&elsewhere));
    assert_eq!(
        fixture.os.observe(&live.name),
        Observed::Running {
            pid: 5,
            memory_in_use: None
        }
    );
    assert_eq!(jobs.sweep().unwrap(), Vec::<JobName>::new());
    fixture.os.unreachable("jammed");
    assert!(matches!(
        jobs.sweep(),
        Err(Error::Unreachable(Unreachable { .. }))
    ));
}

#[test]
fn env_values_never_reach_the_store() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    assert_eq!(job.spec.env_names, vec!["PATH", "TOKEN"]);
    assert_eq!(job.spec.command, vec!["make", "check"]);
    assert_eq!(job.spec.memory_max, Some(1 << 30));
    fixture.os.set(&job.name, ended(How::Exited { code: 0 }, 1));
    jobs.observe(job.id, at(1)).unwrap();
    drop(jobs);
    drop(store);
    let bytes = std::fs::read(fixture.path()).unwrap();
    let wal = std::fs::read(fixture.dir.path().join("state.db-wal")).unwrap_or_default();
    for haystack in [bytes, wal] {
        assert!(
            !haystack.windows(7).any(|window| window == b"hunter2"),
            "an env value reached the state file"
        );
    }
    assert_eq!(
        fixture.count("SELECT count(*) FROM job WHERE spec LIKE '%TOKEN%'"),
        1
    );
}

#[test]
fn a_fenced_job_keeps_its_sandbox_and_a_digest_of_its_environment_but_never_a_value() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let unfenced = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    assert_eq!(unfenced.spec.sandbox, None);
    assert_eq!(unfenced.spec.env_sha256, None);
    let sandbox = os::Sandbox {
        hidden: vec![PathBuf::from("/home/someone")],
        writable: vec![PathBuf::from("/work")],
        read_only: Vec::new(),
    };
    let request = Request {
        sandbox: Some(sandbox.clone()),
        ..fixture.request()
    };
    let fenced = jobs.launch(&request, "owner", at(0)).unwrap();
    assert_eq!(fenced.spec.sandbox, Some(sandbox.clone()));
    assert_eq!(fenced.spec.env_sha256, Some(jobs::env_sha256(&request.env)));
    assert_eq!(fixture.os.starts()[1].sandbox, Some(sandbox));
    drop(jobs);
    drop(store);
    let bytes = std::fs::read(fixture.path()).unwrap();
    let wal = std::fs::read(fixture.dir.path().join("state.db-wal")).unwrap_or_default();
    for haystack in [bytes, wal] {
        assert!(
            !haystack.windows(7).any(|window| window == b"hunter2"),
            "an env value reached the state file"
        );
    }
}

#[test]
fn an_environment_digest_tells_apart_values_that_join_alike() {
    let split = |name: &str, value: &str| {
        jobs::env_sha256(&BTreeMap::from([(String::from(name), String::from(value))]))
    };
    assert_ne!(split("AB", "C"), split("A", "BC"));
    assert_eq!(split("A", "BC"), split("A", "BC"));
}

#[test]
fn a_crash_between_the_commit_and_the_start_leaves_a_row_that_times_out_as_lost() {
    let fixture = Fixture::new();
    let crashing = Scripted::new();
    crashing.before_start(|_| panic!("the process died between the commit and the start"));
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &crashing);
        jobs.launch(&fixture.request(), "owner", at(0))
    }));
    assert!(crashed.is_err());
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let rows = jobs.list(None).unwrap();
    assert_eq!(rows.len(), 1);
    let id = rows[0].id;
    assert_eq!(rows[0].state, State::Launching);
    assert_eq!(jobs.observe(id, at(20)).unwrap().state, State::Launching);
    let lost = jobs.observe(id, at(31)).unwrap();
    assert_eq!(lost.state, State::Lost);
    assert_eq!(fixture.os.forgets(), vec![lost.name]);
}

#[test]
fn a_job_another_process_saw_end_keeps_that_ending_for_whoever_was_looking_at_the_same_moment() {
    for answers_from_before in [false, true] {
        let fixture = Fixture::new();
        let mut store = fixture.store();
        let id = {
            let mut jobs = Jobs::new(&mut store, &fixture.os);
            let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
            fixture.os.set(&job.name, running_using(None));
            jobs.observe(job.id, at(1)).unwrap();
            fixture.os.set(&job.name, ended(How::Exited { code: 0 }, 5));
            job.id
        };
        let mut other_store = fixture.store();
        let keeper = |os: &Scripted| {
            let seen = Jobs::new(&mut other_store, os).observe(id, at(6)).unwrap();
            assert_eq!(seen.state, State::Exited);
        };
        let os = if answers_from_before {
            AnotherLooksFirst::after(&fixture.os, keeper)
        } else {
            AnotherLooksFirst::before(&fixture.os, keeper)
        };
        let mut jobs = Jobs::new(&mut store, &os);
        let seen = jobs.observe(id, at(7)).unwrap();
        assert_eq!(
            (seen.state, seen.ending.unwrap().ended, seen.ended_at),
            (State::Exited, Ended::Exited { code: 0 }, Some(at(5))),
            "an ended job stays ended, whatever a slower look saw"
        );
        assert_eq!(
            steps(&jobs, id),
            [
                step("launching", "started", "running", "running as pid 42"),
                step("running", "exited", "exited", "exit code 0"),
            ],
            "one ending is recorded once"
        );
        assert_eq!(fixture.os.forgets().len(), 1);
    }
}

#[test]
fn a_stop_asked_while_another_process_looks_at_the_job_is_not_undone_by_what_it_saw() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let id = Jobs::new(&mut store, &fixture.os)
        .launch(&fixture.request(), "owner", at(0))
        .unwrap()
        .id;
    let mut other_store = fixture.store();
    let os = AnotherLooksFirst::before(&fixture.os, |os: &Scripted| {
        let mut jobs = Jobs::new(&mut other_store, os);
        let stopping = jobs.stop(id, "owner", "not needed", at(1)).unwrap().job;
        os.set(&stopping.name, running_using(None));
    });
    let mut jobs = Jobs::new(&mut store, &os);
    assert_eq!(jobs.observe(id, at(1)).unwrap().state, State::Stopping);
    let name = jobs.show(id).unwrap().0.name;
    fixture.os.set(&name, Observed::Absent);
    assert_eq!(jobs.observe(id, at(2)).unwrap().state, State::Stopped);
}

#[test]
fn reaching_a_final_state_logs_one_job_ended_with_its_numbers() {
    let fixture = Fixture::new();
    let capture = Capture::default();
    test_log::captured_by(capture.clone(), || {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        fixture.os.set(
            &job.name,
            Observed::Running {
                pid: 5,
                memory_in_use: None,
            },
        );
        jobs.observe(job.id, at(1)).unwrap();
        fixture.os.set(&job.name, ended(How::Exited { code: 3 }, 7));
        jobs.observe(job.id, at(8)).unwrap();
        jobs.observe(job.id, at(9)).unwrap();
    });
    let ended = capture.named("job.ended");
    assert_eq!(ended.len(), 1);
    let fields = &ended[0];
    assert_eq!(fields["id"], "1");
    assert_eq!(fields["name"], format!("{PREFIX}1"));
    assert_eq!(fields["state"], "exited");
    assert_eq!(fields["how"], "exited");
    assert_eq!(fields["code"], "3");
    assert!(!fields.contains_key("signal"));
    assert_eq!(fields["run_ms"], "7000");
    assert_eq!(fields["memory_peak"], "2048");
    assert_eq!(fields["cpu_ns"], "99");
    let transitions = capture.named("transition");
    assert_eq!(transitions.len(), 2);
    assert_eq!(transitions[1]["machine"], "job");
    assert_eq!(
        transitions[1]["detail"],
        r#"{"how":"exited","code":3,"memory_peak":2048,"cpu_ns":99}"#
    );
}

type Fields = BTreeMap<String, String>;

const LEVEL: &str = "level of the event";

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<(String, Fields)>>>);

impl Capture {
    fn named(&self, name: &str) -> Vec<Fields> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(seen, _)| seen == name)
            .map(|(_, fields)| fields.clone())
            .collect()
    }
}

struct FieldVisitor<'a>(&'a mut Fields);

impl Visit for FieldVisitor<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }

    fn record_i128(&mut self, field: &Field, value: i128) {
        self.0.insert(
            field.name().to_owned(),
            format!("{value} as an i128, which the log keeps as text: log an i64"),
        );
    }

    fn record_u128(&mut self, field: &Field, value: u128) {
        self.0.insert(
            field.name().to_owned(),
            format!("{value} as a u128, which the log keeps as text: log a u64"),
        );
    }
}

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let mut fields = Fields::new();
        fields.insert(String::from(LEVEL), event.metadata().level().to_string());
        event.record(&mut FieldVisitor(&mut fields));
        self.0
            .lock()
            .unwrap()
            .push((event.metadata().name().to_owned(), fields));
    }
}

#[test]
fn jobs_are_found_by_the_start_of_their_tag_and_only_by_its_start() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    for tag in [
        "t1.a1.e5.c1.r1",
        "t1.a1.e5.c11.r1",
        "t1.a1.e5.c1.r2",
        "x.t1.a1.e5.c1.r3",
    ] {
        let tagged = Request {
            tag: Some(tag.to_owned()),
            ..fixture.request()
        };
        jobs.launch(&tagged, "lane", at(0)).unwrap();
    }
    jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    let found: Vec<String> = jobs
        .tagged_from("t1.a1.e5.c1.r")
        .unwrap()
        .into_iter()
        .filter_map(|job| job.tag)
        .collect();
    assert_eq!(found, ["t1.a1.e5.c1.r1", "t1.a1.e5.c1.r2"]);
}

#[test]
fn two_stores_made_in_the_same_minute_get_different_job_name_prefixes() {
    let first = jobs::name_prefix("019a2535-9b41-753a-a60c-64e77f8c9b6f");
    let second = jobs::name_prefix("019a2535-9b42-7f01-8d2e-0b1c2d3e4f50");
    assert_eq!(first, "wf-7f8c9b6f-");
    assert_eq!(second, "wf-2d3e4f50-");
}

#[test]
fn a_jobs_service_name_finds_the_job_and_another_name_finds_none() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "lane", at(0)).unwrap();
    assert_eq!(jobs.by_name(&job.name).unwrap(), Some(job));
    assert_eq!(
        jobs.by_name(&os::JobName::new("pipewire").unwrap())
            .unwrap(),
        None
    );
}

#[test]
fn a_tag_names_one_job_and_a_second_launch_with_it_is_refused() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let tagged = Request {
        tag: Some(String::from("t1.a1.s0")),
        ..fixture.request()
    };
    assert_eq!(jobs.by_tag("t1.a1.s0").unwrap(), None);
    let job = jobs.launch(&tagged, "lane", at(0)).unwrap();
    assert_eq!(job.tag.as_deref(), Some("t1.a1.s0"));
    assert_eq!(jobs.by_tag("t1.a1.s0").unwrap(), Some(job.clone()));
    let refused = jobs.launch(&tagged, "lane", at(1)).unwrap_err();
    assert!(
        matches!(&refused, Error::TagTaken { tag, job: taken } if tag == "t1.a1.s0" && *taken == job.id),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        "tag t1.a1.s0 already names job 1: a tag starts one job, never a second"
    );
    assert_eq!(fixture.os.starts().len(), 1);
    assert_eq!(jobs.list(None).unwrap().len(), 1);
    jobs.launch(&fixture.request(), "owner", at(2)).unwrap();
    jobs.launch(&fixture.request(), "owner", at(2)).unwrap();
    assert_eq!(
        fixture.count("SELECT count(*) FROM job WHERE tag IS NULL"),
        2
    );
}

const GIB: u64 = 1 << 30;

fn gib(n: u64) -> Memory {
    Memory::Known { bytes: n * GIB }
}

fn no_room(result: Result<Job, Error>) -> NoRoom {
    match result {
        Err(Error::NoRoom(no_room)) => *no_room,
        other => panic!("admitted, or refused for another reason: {other:?}"),
    }
}

#[test]
fn memory_pressure_refuses_a_declared_need_even_when_the_bytes_would_fit() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(9));
    let mut factory = fixture.factory(&[]);
    let request = fixture.needing(2);
    for pressure in [MemoryPressure::Warning, MemoryPressure::Critical] {
        fixture.os.set_memory_pressure(pressure);
        let refused = no_room(factory.launches(&request, 0));
        assert_eq!(refused.room.left(), Some(6 * GIB));
        assert_eq!(refused.lacks().high_memory_pressure, Some(pressure));
        assert_eq!(refused.lacks().memory, None, "the bytes fit");
        let why = refused.to_string();
        assert!(
            why.contains("memory pressure") && why.contains(&pressure.to_string()),
            "{why}"
        );
        assert!(fixture.os.starts().is_empty());
    }
    fixture.os.set_memory_pressure(MemoryPressure::Unknown);
    factory.launches(&request, 1).unwrap();
    fixture.os.set_available(gib(1));
    no_room(factory.launches(&request, 2));
}

#[test]
fn a_job_without_a_declared_need_can_take_a_slot_while_another_waits_for_pressure_to_ease() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(9));
    let mut factory = fixture.factory(&[("heavy", 1)]);
    let heavy = fixture.taking(&["heavy"]);
    let declared = Request {
        slots: heavy.slots.clone(),
        merge_check: true,
        ..fixture.needing(2)
    };
    let mut wait = WaitForRoom::new();
    fixture.os.set_memory_pressure(MemoryPressure::Warning);
    no_room(factory.asks(&declared, &mut wait, 0));
    let job = factory.launches(&heavy, 1).unwrap();
    fixture.ends(&job, 2);
    fixture.os.set_memory_pressure(MemoryPressure::Normal);
    factory.asks(&declared, &mut wait, 3).unwrap();
}

#[test]
fn a_job_without_a_declared_need_starts_at_every_memory_pressure_level() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[]);
    for pressure in [
        MemoryPressure::Normal,
        MemoryPressure::Warning,
        MemoryPressure::Critical,
        MemoryPressure::Unknown,
    ] {
        fixture.os.set_memory_pressure(pressure);
        factory.launches(&fixture.request(), 0).unwrap();
    }
}

#[test]
fn a_job_that_names_its_need_starts_only_when_that_much_is_left_and_otherwise_writes_no_row() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(12));
    let refused = no_room(jobs.launch(&fixture.needing(10), "lane", at(0)));
    assert_eq!(refused.needed, Some(10 * GIB));
    assert_eq!(refused.room.reserve, 3 * GIB);
    assert_eq!(refused.room.left(), Some(9 * GIB));
    assert_eq!(
        refused.to_string(),
        "no room: it needs 10.0 GiB free, and 9.0 GiB is left to admit into: 12.0 GiB available, less 3.0 GiB kept back for the rest of the machine, less 0 MiB that running jobs hold back, less 0 MiB kept as the one margin for any job outgrowing what it has shown (wf job room shows what each holds back and why)"
    );
    assert_eq!(fixture.count("SELECT count(*) FROM job"), 0);
    assert!(fixture.os.starts().is_empty());
    fixture.os.set_available(gib(13));
    let job = jobs.launch(&fixture.needing(10), "lane", at(1)).unwrap();
    assert_eq!(job.spec.memory_needed, Some(10 * GIB));
    assert_eq!(fixture.os.starts().len(), 1);
}

#[test]
fn what_running_jobs_have_held_back_into_is_held_for_them() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(16));
    let first = jobs.launch(&fixture.needing(8), "lane", at(0)).unwrap();
    fixture.os.set(
        &first.name,
        Observed::Running {
            pid: 4,
            memory_in_use: None,
        },
    );
    jobs.observe(first.id, at(1)).unwrap();
    fixture.os.set_held(&first.name, gib(2));
    let refused = no_room(jobs.launch(&fixture.needing(8), "lane", at(2)));
    assert_eq!(refused.room.held_for_others(), 6 * GIB);
    assert_eq!(refused.room.left(), Some(7 * GIB));
    fixture.os.set_held(&first.name, gib(8));
    fixture.os.set_available(gib(10));
    let refused = no_room(jobs.launch(&fixture.needing(8), "lane", at(3)));
    assert_eq!(refused.room.held_for_others(), 0);
    assert_eq!(refused.room.left(), Some(7 * GIB));
    jobs.launch(&fixture.needing(7), "lane", at(4)).unwrap();
}

const MIB: u64 = 1 << 20;

fn peaked(bytes: u64, second: i64) -> Observed {
    Observed::Ended(End {
        how: How::Exited { code: 0 },
        ended_at: Some(at(second)),
        memory_peak: Some(bytes),
        cpu_ns: None,
        timed_out: false,
        asleep: None,
    })
}

#[test]
fn two_settled_jobs_each_using_500_mib_of_a_7_gib_need_leave_all_but_one_margin_to_admit_into() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(20));
    for _ in 0..2 {
        let job = jobs.launch(&fixture.needing(7), "lane", at(0)).unwrap();
        fixture.os.set(
            &job.name,
            Observed::Running {
                pid: 4,
                memory_in_use: None,
            },
        );
        fixture
            .os
            .set_held(&job.name, Memory::Known { bytes: 500 * MIB });
        fixture.os.set_peak(&job.name, 500 * MIB);
    }
    fixture.os.set_available(gib(10));
    let room = jobs.room(at(200)).unwrap();
    for promise in &room.promised {
        assert_eq!(promise.expected.size, 500 * MIB);
        assert_eq!(promise.expected.margin, 512 * MIB);
        assert_eq!(promise.expected.basis, Basis::Shown { peak: 500 * MIB });
        assert_eq!(promise.held_back, 0);
    }
    assert_eq!(room.margin(), 512 * MIB);
    assert_eq!(room.left(), Some(7 * GIB - 512 * MIB));
    let a_margin_each_would_leave = 7 * GIB - 2 * 512 * MIB;
    let first_run = Request {
        memory_needed: Some(a_margin_each_would_leave + 256 * MIB),
        ..fixture.request()
    };
    jobs.launch(&first_run, "lane", at(200)).unwrap();
}

#[test]
fn a_settling_job_holds_its_whole_need() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(10));
    let first = jobs.launch(&fixture.needing(7), "lane", at(0)).unwrap();
    fixture.os.set(
        &first.name,
        Observed::Running {
            pid: 4,
            memory_in_use: None,
        },
    );
    fixture
        .os
        .set_held(&first.name, Memory::Known { bytes: 500 * MIB });
    fixture.os.set_peak(&first.name, 500 * MIB);
    let refused = no_room(jobs.launch(&fixture.needing(6), "lane", at(119)));
    let promise = &refused.room.promised[0];
    assert_eq!(
        promise.expected.basis,
        Basis::Settling {
            until: at(0) + DEFAULT_MEMORY_SETTLE
        }
    );
    assert_eq!(promise.held_back, 7 * GIB - 500 * MIB);
    assert_eq!(promise.expected.margin, 0);
    assert_eq!(refused.room.margin(), 0);
    jobs.launch(&fixture.needing(6), "lane", at(120)).unwrap();
}

#[test]
fn a_command_with_an_earlier_peak_holds_that_from_launch_and_is_admitted_against_it() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(20));
    let peaks = [4 * GIB, GIB, GIB, 900 * MIB, GIB, GIB];
    for (second, peak) in (0..).step_by(10).zip(peaks) {
        let job = jobs
            .launch(&fixture.needing(6), "lane", at(second))
            .unwrap();
        fixture.os.set(&job.name, peaked(peak, second + 5));
        jobs.observe(job.id, at(second + 5)).unwrap();
    }
    let other = Request {
        command: vec![String::from("make"), String::from("other")],
        ..fixture.needing(6)
    };
    let job = jobs.launch(&other, "lane", at(100)).unwrap();
    fixture.os.set(&job.name, peaked(5 * GIB, 105));
    jobs.observe(job.id, at(105)).unwrap();
    fixture.os.set_available(gib(5));
    let ours = jobs.launch(&fixture.needing(6), "lane", at(200)).unwrap();
    let started = fixture.os.starts();
    assert_eq!(
        started.last().unwrap().memory_earlier_peak,
        Some(EarlierPeak {
            bytes: GIB,
            counts_files: true
        })
    );
    assert_eq!(ours.spec.memory_needed, Some(6 * GIB));
    fixture.os.set(
        &ours.name,
        Observed::Running {
            pid: 4,
            memory_in_use: None,
        },
    );
    fixture
        .os
        .set_held(&ours.name, Memory::Known { bytes: 200 * MIB });
    let room = jobs.room(at(201)).unwrap();
    let promise = &room.promised[0];
    assert_eq!(promise.expected.basis, Basis::EarlierRuns { peak: GIB });
    assert_eq!(promise.expected.size, GIB);
    assert_eq!(promise.expected.margin, 512 * MIB);
    assert_eq!(promise.held_back, GIB - 200 * MIB);
    let refused = no_room(jobs.launch(&fixture.needing(6), "lane", at(202)));
    assert!(
        refused.to_string().starts_with(
            "no room: it declared 6.0 GiB and needs 1.0 GiB free, as earlier runs of its command peaked at 1.0 GiB (the files the system keeps in memory for it are counted too, as none of those runs was read at least every 10s from launch to end), and 712 MiB is left to admit into: 5.0 GiB available, less 3.0 GiB kept back for the rest of the machine, less 824 MiB that running jobs hold back, less 512 MiB kept as the one margin"
        ),
        "{refused}"
    );
}

fn holding(held: u64, with_files: u64) -> Observed {
    Observed::Running {
        pid: 42,
        memory_in_use: Some(InUse {
            with_files,
            held: Some(held),
        }),
    }
}

fn a_run_read_every(
    seconds: usize,
    jobs: &mut Jobs<'_>,
    fixture: &Fixture,
    launched: i64,
    held_at: impl Fn(i64) -> u64,
) -> Job {
    let job = jobs
        .launch(&fixture.needing(9), "lane", at(launched))
        .unwrap();
    for second in (0..60).step_by(seconds) {
        fixture.os.set(&job.name, holding(held_at(second), 8 * GIB));
        jobs.observe(job.id, at(launched + second)).unwrap();
    }
    fixture.os.set(&job.name, peaked(8 * GIB, launched + 60));
    jobs.observe(job.id, at(launched + 60)).unwrap()
}

#[test]
fn a_command_whose_runs_peaked_at_8_gib_with_6_of_files_is_admitted_where_3_gib_are_free_beyond_the_reserve()
 {
    for (seconds, held_peak) in [(10, Some(2 * GIB)), (20, None)] {
        let fixture = Fixture::new();
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        fixture.os.set_available(gib(20));
        let run = a_run_read_every(seconds, &mut jobs, &fixture, 0, |_| 2 * GIB);
        let ending = run.ending.unwrap();
        assert_eq!(ending.memory_peak, Some(8 * GIB));
        assert_eq!(ending.memory_held_peak, held_peak);
        fixture.os.set_available(gib(3 + 3));
        let launched = jobs.launch(&fixture.needing(9), "lane", at(100));
        if held_peak.is_some() {
            launched.unwrap();
            let spec = fixture.os.starts().pop().unwrap();
            assert_eq!(
                spec.memory_earlier_peak,
                Some(EarlierPeak {
                    bytes: 2 * GIB,
                    counts_files: false
                })
            );
            assert_eq!(spec.memory_earlier_curve.unwrap().peak(), 2 * GIB);
        } else {
            let expected = no_room(launched).expected.unwrap();
            assert_eq!(expected.size, 8 * GIB);
            assert_eq!(
                expected.counts_files,
                Some(CountsFiles::EarlierRunsNotReadCloselyEnough)
            );
        }
    }
}

#[test]
fn a_linkers_half_minute_counts_in_the_peak_of_what_a_run_held() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(20));
    let run = a_run_read_every(10, &mut jobs, &fixture, 0, |second| {
        if (25..55).contains(&second) {
            6 * GIB
        } else {
            GIB
        }
    });
    assert_eq!(run.ending.unwrap().memory_held_peak, Some(6 * GIB));
    assert_eq!(
        fixture.count("SELECT count(*) FROM job_memory WHERE held < most"),
        fixture.count("SELECT count(*) FROM job_memory")
    );
}

#[test]
fn a_run_read_closely_is_counted_alone_never_mixed_with_runs_whose_peaks_count_files() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(31));
    a_run_read_every(20, &mut jobs, &fixture, 0, |_| 2 * GIB);
    a_run_read_every(5, &mut jobs, &fixture, 100, |_| 2 * GIB);
    a_run_read_every(20, &mut jobs, &fixture, 200, |_| 2 * GIB);
    jobs.launch(&fixture.needing(9), "lane", at(300)).unwrap();
    let spec = fixture.os.starts().pop().unwrap();
    assert_eq!(
        spec.memory_earlier_peak,
        Some(EarlierPeak {
            bytes: 2 * GIB,
            counts_files: false
        })
    );
    assert_eq!(spec.memory_earlier_curve.unwrap().peak(), 2 * GIB);
}

#[test]
fn a_running_job_holds_back_up_to_its_peak_from_what_it_holds_not_from_the_files_kept_for_it() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(20));
    let job = jobs.launch(&fixture.needing(9), "lane", at(0)).unwrap();
    for second in 0..=130 {
        let held = if second < 60 { 3 * GIB } else { GIB };
        fixture.os.set(&job.name, holding(held, 8 * GIB));
        jobs.observe(job.id, at(second)).unwrap();
    }
    fixture.os.set_held(&job.name, gib(1));
    fixture.os.set_with_files(&job.name, 8 * GIB, Some(8 * GIB));

    let read = &jobs.room(at(131)).unwrap().promised[0];
    assert_eq!((read.held.known(), read.peak), (Some(GIB), Some(3 * GIB)));
    assert_eq!(read.with_files.in_use, gib(8));
    assert_eq!(read.held_back, 2 * GIB);
    assert_eq!(read.expected.why(), "it has peaked at 3.0 GiB");

    let below_a_known_peak = &jobs.room(at(150)).unwrap().promised[0];
    assert_eq!(below_a_known_peak.held_back, 2 * GIB);
    assert_eq!(
        below_a_known_peak.expected.why(),
        "it has peaked at 3.0 GiB (its own peak is at least 3.0 GiB and may be higher, as it was not read at least every 10s since its launch)"
    );

    fixture.os.set_held(&job.name, gib(3));
    let no_longer_read = &jobs.room(at(150)).unwrap().promised[0];
    assert_eq!(no_longer_read.expected.size, 8 * GIB);
    assert_eq!(no_longer_read.held_back, 0);
    assert_eq!(
        no_longer_read.expected.why(),
        "it has peaked at 8.0 GiB (the files the system keeps in memory for it are counted too, as it was not read at least every 10s since its launch)"
    );

    fixture.os.set_held_unread(&job.name, "no memory.stat");
    let unread = &jobs.room(at(131)).unwrap().promised[0];
    assert_eq!(unread.held, gib(8));
    assert_eq!(unread.expected.size, 8 * GIB);
    assert_eq!(
        unread.expected.why(),
        "it has peaked at 8.0 GiB (the files the system keeps in memory for it are counted too, as what it holds without them cannot be read: no memory.stat)"
    );
}

#[test]
fn a_job_that_outgrew_its_commands_closely_read_runs_keeps_its_own_peak_through_a_gap_in_its_readings()
 {
    const MAY_BE_HIGHER: &str = "(its own peak is at least 6.0 GiB and may be higher, as it was not read at least every 10s since its launch)";
    for (last_read, settled) in [(60, false), (200, true)] {
        let fixture = Fixture::new();
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        fixture.os.set_available(gib(31));
        a_run_read_every(10, &mut jobs, &fixture, 0, |_| 2 * GIB);
        let job = jobs.launch(&fixture.needing(9), "lane", at(100)).unwrap();
        let spec = fixture.os.starts().pop().unwrap();
        assert_eq!(spec.memory_earlier_curve.unwrap().peak(), 2 * GIB);
        for second in 0..=last_read {
            let held = if second < 30 { 6 * GIB } else { GIB };
            fixture.os.set(&job.name, holding(held, 8 * GIB));
            jobs.observe(job.id, at(100 + second)).unwrap();
        }
        fixture.os.set_with_files(&job.name, 8 * GIB, Some(8 * GIB));
        let seen = |jobs: &mut Jobs<'_>, held: u64, second: i64| {
            fixture.os.set_held(&job.name, gib(held));
            let promise = jobs.room(at(100 + second)).unwrap().promised.remove(0);
            assert_eq!(promise.settled, settled);
            assert_eq!(promise.peak, Some(6 * GIB));
            assert_eq!(promise.expected.basis, Basis::Shown { peak: 6 * GIB });
            assert_eq!(promise.held_back, (6 - held) * GIB);
            promise.expected.why()
        };
        let read_closely = seen(&mut jobs, 1, last_read + 10);
        assert_eq!(read_closely, "it has peaked at 6.0 GiB");

        let unread = last_read + 11;
        for held in [1, 3] {
            let why = seen(&mut jobs, held, unread);
            assert_eq!(why, format!("it has peaked at 6.0 GiB {MAY_BE_HIGHER}"));
        }
        for second in [unread, unread + 1] {
            fixture.os.set(&job.name, holding(GIB, 8 * GIB));
            jobs.observe(job.id, at(100 + second)).unwrap();
            let why = seen(&mut jobs, 1, second);
            assert_eq!(why, format!("it has peaked at 6.0 GiB {MAY_BE_HIGHER}"));
        }

        fixture.os.set(&job.name, peaked(8 * GIB, 100 + unread + 2));
        let ended = jobs.observe(job.id, at(100 + unread + 2)).unwrap();
        assert_eq!(ended.ending.unwrap().memory_held_peak, None);
    }
}

#[test]
fn a_gap_in_a_jobs_readings_is_told_where_its_commands_earlier_runs_are_what_it_is_counted_on() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(31));
    a_run_read_every(10, &mut jobs, &fixture, 0, |_| 4 * GIB);
    let job = jobs.launch(&fixture.needing(9), "lane", at(100)).unwrap();
    fixture.os.set(&job.name, holding(2 * GIB, 8 * GIB));
    jobs.observe(job.id, at(105)).unwrap();
    fixture.os.set_held(&job.name, gib(1));
    let promise = &jobs.room(at(120)).unwrap().promised[0];
    assert_eq!(promise.held_back, 3 * GIB);
    assert_eq!(
        promise.expected.why(),
        "earlier runs of its command peaked at 4.0 GiB (its own peak is at least 2.0 GiB and may be higher, as it was not read at least every 10s since its launch)"
    );
}

fn following_minute_by_minute(jobs: &mut Jobs<'_>, fixture: &Fixture, job: &Job, mib: &[u64]) {
    let launched = job.launched_at.as_second() - at(0).as_second();
    for (minute, mib) in (0..).zip(mib) {
        fixture.os.set(&job.name, running_using(Some(*mib)));
        jobs.observe(job.id, at(launched + minute * 60 + 1))
            .unwrap();
    }
}

fn a_build_then_a_long_test() -> Vec<u64> {
    let mut mib = vec![2745, 2752, 1786, 232];
    mib.extend([180; 17]);
    mib.extend([99; 24]);
    mib
}

#[test]
fn a_running_job_past_its_settle_time_holds_what_its_commands_earlier_runs_used_from_its_minute_on_not_their_early_peak()
 {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(31));
    let earlier = jobs.launch(&fixture.needing(4), "lane", at(0)).unwrap();
    following_minute_by_minute(&mut jobs, &fixture, &earlier, &a_build_then_a_long_test());
    fixture
        .os
        .set(&earlier.name, peaked(2818 * MIB, 44 * 60 + 30));
    jobs.observe(earlier.id, at(44 * 60 + 30)).unwrap();

    let launched = 50 * 60;
    let checks: Vec<Job> = (0..3)
        .map(|_| {
            jobs.launch(&fixture.needing(4), "lane", at(launched))
                .unwrap()
        })
        .collect();
    let curve = fixture
        .os
        .starts()
        .last()
        .unwrap()
        .memory_earlier_curve
        .clone()
        .unwrap();
    assert_eq!(curve.peak(), 2752 * MIB);
    for (job, (in_use, peak)) in checks.iter().zip([(200, 2818), (100, 442), (60, 118)]) {
        fixture.os.set(&job.name, running_using(None));
        fixture.os.set_held(
            &job.name,
            Memory::Known {
                bytes: in_use * MIB,
            },
        );
        fixture.os.set_peak(&job.name, peak * MIB);
    }
    let bases = |room: &Room| -> Vec<String> {
        room.promised
            .iter()
            .map(|promise| promise.expected.basis.to_string())
            .collect()
    };

    let settling = jobs.room(at(launched + 60)).unwrap();
    assert_eq!(
        bases(&settling),
        [
            "it has peaked at 2.7 GiB",
            "earlier runs of its command peaked at 2.7 GiB",
            "earlier runs of its command peaked at 2.7 GiB",
        ]
    );

    let just_settled = jobs.room(at(launched + 2 * 60)).unwrap();
    assert_eq!(
        just_settled.promised[1].expected.basis,
        Basis::EarlierRunsFrom {
            minute: 2,
            most: 1786 * MIB
        }
    );

    let past_the_build = jobs.room(at(launched + 5 * 60 + 30)).unwrap();
    assert_eq!(
        bases(&past_the_build),
        [
            "it uses 200 MiB now, more than the 180 MiB earlier runs of its command used at most from minute 5 on",
            "earlier runs of its command used at most 180 MiB from minute 5 on",
            "earlier runs of its command used at most 180 MiB from minute 5 on",
        ]
    );
    let sizes: Vec<u64> = past_the_build
        .promised
        .iter()
        .map(|promise| promise.expected.size / MIB)
        .collect();
    assert_eq!(sizes, [200, 180, 180]);
    assert_eq!(past_the_build.held_for_others(), 200 * MIB);
    assert_eq!(past_the_build.margin(), 512 * MIB);

    fixture.os.set_available(gib(17));
    let build = Request {
        command: vec![String::from("make"), String::from("build")],
        ..fixture.needing(3)
    };
    jobs.launch(&build, "lane", at(launched + 5 * 60 + 31))
        .unwrap();

    let past_every_earlier_run = jobs.room(at(launched + 50 * 60)).unwrap();
    assert_eq!(
        past_every_earlier_run.promised[2]
            .expected
            .basis
            .to_string(),
        "it uses 60 MiB now, and no earlier run of its command lasted to minute 50"
    );
    assert_eq!(past_every_earlier_run.promised[2].held_back, 0);
}

#[test]
fn a_running_job_that_outgrew_every_earlier_run_of_its_command_holds_its_own_peak() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(31));
    let earlier = jobs.launch(&fixture.needing(4), "lane", at(0)).unwrap();
    following_minute_by_minute(&mut jobs, &fixture, &earlier, &[900, 300, 100]);
    fixture.os.set(&earlier.name, peaked(900 * MIB, 150));
    jobs.observe(earlier.id, at(150)).unwrap();
    let job = jobs.launch(&fixture.needing(4), "lane", at(600)).unwrap();
    fixture.os.set(&job.name, running_using(None));
    fixture
        .os
        .set_held(&job.name, Memory::Known { bytes: 100 * MIB });
    fixture.os.set_peak(&job.name, 2 * GIB);
    let room = jobs.room(at(600 + 10 * 60)).unwrap();
    assert_eq!(
        room.promised[0].expected.basis,
        Basis::Shown { peak: 2 * GIB }
    );
    assert_eq!(room.promised[0].held_back, 2 * GIB - 100 * MIB);
}

#[test]
fn a_running_job_whose_commands_earlier_runs_were_not_followed_from_launch_to_end_holds_its_own_peak_after_settling()
 {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(31));
    let unfollowed = jobs.launch(&fixture.needing(4), "lane", at(0)).unwrap();
    fixture.os.set(&unfollowed.name, peaked(3686 * MIB, 600));
    jobs.observe(unfollowed.id, at(600)).unwrap();
    let followed_late = jobs.launch(&fixture.needing(4), "lane", at(1200)).unwrap();
    fixture
        .os
        .set(&followed_late.name, running_using(Some(100)));
    jobs.observe(followed_late.id, at(1200 + 5 * 60)).unwrap();
    fixture
        .os
        .set(&followed_late.name, peaked(3 * GIB, 1200 + 6 * 60));
    jobs.observe(followed_late.id, at(1200 + 6 * 60)).unwrap();
    let followed_with_a_gap = jobs.launch(&fixture.needing(4), "lane", at(2400)).unwrap();
    fixture
        .os
        .set(&followed_with_a_gap.name, running_using(Some(100)));
    jobs.observe(followed_with_a_gap.id, at(2400 + 1)).unwrap();
    jobs.observe(followed_with_a_gap.id, at(2400 + 6 * 60))
        .unwrap();
    fixture.os.set(
        &followed_with_a_gap.name,
        peaked(3 * GIB, 2400 + 6 * 60 + 1),
    );
    jobs.observe(followed_with_a_gap.id, at(2400 + 6 * 60 + 1))
        .unwrap();

    let launched = 3600;
    let job = jobs
        .launch(&fixture.needing(4), "lane", at(launched))
        .unwrap();
    assert_eq!(
        fixture.os.starts().last().unwrap().memory_earlier_curve,
        None
    );
    fixture.os.set(&job.name, running_using(None));
    fixture
        .os
        .set_held(&job.name, Memory::Known { bytes: 100 * MIB });
    fixture.os.set_peak(&job.name, 442 * MIB);
    let settling = jobs.room(at(launched + 60)).unwrap();
    assert_eq!(
        settling.promised[0].expected.basis,
        Basis::EarlierRuns { peak: 3686 * MIB }
    );
    let settled = jobs.room(at(launched + 10 * 60)).unwrap();
    assert_eq!(
        settled.promised[0].expected.basis.to_string(),
        "it has peaked at 442 MiB, and came with no record of when its command's earlier runs used memory, which wf keeps only for runs followed from launch to end"
    );
    assert_eq!(settled.promised[0].held_back, 342 * MIB);
}

#[test]
fn every_refusal_is_logged_where_it_is_decided_with_the_numbers_it_was_decided_on() {
    let fixture = Fixture::new();
    let capture = Capture::default();
    let refused = test_log::captured_by(capture.clone(), || {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        fixture.os.set_available(gib(10));
        let first = jobs.launch(&fixture.needing(2), "lane", at(0)).unwrap();
        fixture.os.set(
            &first.name,
            Observed::Running {
                pid: 4,
                memory_in_use: None,
            },
        );
        fixture.os.set_held(&first.name, gib(1));
        fixture.os.set_peak(&first.name, 2 * GIB);
        let request = Request {
            command: vec![String::from("make"), String::from("big")],
            tag: Some(String::from("t1.a1.s2")),
            slots: vec![String::from("heavy")],
            ..fixture.needing(6)
        };
        no_room(jobs.launch(&request, "lane", at(300)))
    });
    let logged = capture.named("job.refused");
    assert_eq!(logged.len(), 1, "{logged:?}");
    let fields = &logged[0];
    assert_eq!(fields["argv"], r#"["make", "big"]"#);
    assert_eq!(fields["dir"], "/work");
    assert_eq!(fields["tag"], "t1.a1.s2");
    assert_eq!(fields["memory_needed"], (6 * GIB).to_string());
    assert_eq!(fields["memory_size"], (6 * GIB).to_string());
    assert_eq!(
        fields["memory_basis"],
        "no earlier run of its command, so its declared need"
    );
    assert_eq!(fields["available"], (10 * GIB).to_string());
    assert_eq!(fields["reserve"], (3 * GIB).to_string());
    assert_eq!(fields["held_back"], GIB.to_string());
    assert_eq!(fields["margin"], GIB.to_string());
    assert_eq!(fields["left"], (5 * GIB).to_string());
    assert_eq!(fields["slots"], "heavy");
    assert_eq!(fields["why"], refused.to_string());
}

fn captured<T>(work: impl FnOnce() -> T) -> (T, Capture) {
    let capture = Capture::default();
    let value = test_log::captured_by(capture.clone(), work);
    (value, capture)
}

#[test]
fn a_wait_is_logged_when_it_begins_every_ten_minutes_while_it_lasts_and_when_it_finds_room_never_once_a_poll()
 {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(5));
    let (job, capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let request = Request {
            tag: Some(String::from("t1.a1.s2")),
            ..fixture.needing(6)
        };
        let mut wait = WaitForRoom::new();
        let polls = 25 * 60 / 15;
        for poll in 0..polls {
            no_room(jobs.launch_or_wait(&request, "owner", &mut wait, at(poll * 15)));
        }
        assert_eq!(wait.state(), room_wait::State::Waiting);
        assert_eq!(wait.began(), Some(at(0)));
        assert_eq!(wait.logged_at(), Some(at(1200)));
        fixture.os.set_available(gib(9));
        let job = jobs
            .launch_or_wait(&request, "owner", &mut wait, at(polls * 15))
            .unwrap();
        assert_eq!(wait.state(), room_wait::State::Admitted);
        job
    });
    assert!(capture.named(REFUSED_EVENT).is_empty());
    let waits = capture.named(WAITS_FOR_ROOM_EVENT);
    let waited: Vec<&str> = waits
        .iter()
        .map(|beat| beat["waited_ms"].as_str())
        .collect();
    assert_eq!(waited, ["0", "600000", "1200000"]);
    let levels: Vec<&str> = waits.iter().map(|beat| beat[LEVEL].as_str()).collect();
    assert_eq!(
        levels,
        ["INFO", "DEBUG", "DEBUG"],
        "it says why once, and its steady beat stays in the log"
    );
    let first = &waits[0];
    assert_eq!(first["argv"], r#"["make", "check"]"#);
    assert_eq!(first["dir"], "/work");
    assert_eq!(first["tag"], "t1.a1.s2");
    assert_eq!(first["pid"], std::process::id().to_string());
    assert_eq!(first["memory_needed"], (6 * GIB).to_string());
    assert_eq!(first["memory_size"], (6 * GIB).to_string());
    assert_eq!(first["available"], (5 * GIB).to_string());
    assert_eq!(first["reserve"], (3 * GIB).to_string());
    assert_eq!(first["left"], (2 * GIB).to_string());
    assert!(first["why"].starts_with("no room: it needs 6.0 GiB free"));
    assert!(waits.iter().all(|beat| beat["wait"] == first["wait"]));
    let found = capture.named(FOUND_ROOM_EVENT);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["wait"], first["wait"]);
    assert_eq!(found[0]["id"], job.id.0.to_string());
    assert_eq!(found[0]["waited_ms"], "1500000");
    assert_eq!(found[0]["waited_for"], "6.0 GiB of memory");
    assert!(capture.named(LEFT_WITHOUT_ROOM_EVENT).is_empty());
}

#[test]
fn a_wait_says_why_again_when_what_it_lacks_changes_and_only_then() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(20));
    let ((), capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(heavy_slots(1));
        let heavy = Request {
            slots: vec![String::from("heavy")],
            ..fixture.needing(1)
        };
        let first = jobs.launch(&heavy, "lane", at(0)).unwrap();
        fixture.os.set(
            &first.name,
            Observed::Running {
                pid: 4,
                memory_in_use: None,
            },
        );
        fixture.os.set_held(&first.name, gib(1));
        let mut wait = WaitForRoom::new();
        for second in [10, 25, 40] {
            no_room(jobs.launch_or_wait(&heavy, "owner", &mut wait, at(second)));
        }
        fixture.os.set_available(gib(3));
        for second in [55, 70] {
            no_room(jobs.launch_or_wait(&heavy, "owner", &mut wait, at(second)));
        }
        assert_eq!(
            wait.lacks().unwrap().to_string(),
            "1.0 GiB of memory, the slot heavy"
        );
        wait.leave("done here", at(71));
    });
    let waits = capture.named(WAITS_FOR_ROOM_EVENT);
    let said: Vec<(&str, &str)> = waits
        .iter()
        .map(|beat| (beat[LEVEL].as_str(), beat["waited_ms"].as_str()))
        .collect();
    assert_eq!(said, [("INFO", "0"), ("INFO", "45000")]);
    assert!(waits[0]["why"].starts_with("no room: the slot heavy is full"));
    assert!(
        waits[1]["why"].starts_with("no room: it needs 1.0 GiB free"),
        "{:?}",
        waits[1]
    );
}

#[test]
fn a_wait_logs_when_the_bytes_fit_but_memory_pressure_is_high() {
    let fixture = Fixture::new();
    let ((), capture) = captured(|| {
        let mut factory = fixture.factory(&[]);
        let request = fixture.needing(2);
        let mut wait = WaitForRoom::new();
        fixture.os.set_available(gib(4));
        no_room(factory.asks(&request, &mut wait, 0));
        fixture.os.set_available(gib(9));
        fixture.os.set_memory_pressure(MemoryPressure::Warning);
        no_room(factory.asks(&request, &mut wait, 15));
        fixture.os.set_memory_pressure(MemoryPressure::Normal);
        factory.asks(&request, &mut wait, 30).unwrap();
    });
    let waits = capture.named(WAITS_FOR_ROOM_EVENT);
    assert_eq!(
        waits.len(),
        2,
        "log the change to memory pressure at once: {waits:?}"
    );
    assert!(waits[0]["why"].starts_with("no room: it needs 2.0 GiB free"));
    assert_eq!(waits[1]["waited_ms"], "15000");
    assert_eq!(
        waits[1]["why"],
        "no room: memory pressure is at warning level"
    );
    let found = capture.named(FOUND_ROOM_EVENT);
    assert_eq!(found[0]["waited_for"], "memory pressure to ease");
}

#[test]
fn a_wait_whose_lack_comes_and_goes_says_each_lack_once_not_once_a_flap() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(20));
    let ((), capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(heavy_slots(1));
        let heavy = Request {
            slots: vec![String::from("heavy")],
            ..fixture.needing(1)
        };
        let first = jobs.launch(&heavy, "lane", at(0)).unwrap();
        fixture.os.set(
            &first.name,
            Observed::Running {
                pid: 4,
                memory_in_use: None,
            },
        );
        fixture.os.set_held(&first.name, gib(1));
        let mut wait = WaitForRoom::new();
        for (ask, available) in (1..).zip([20, 3, 20, 3, 20, 3]) {
            fixture.os.set_available(gib(available));
            no_room(jobs.launch_or_wait(&heavy, "owner", &mut wait, at(ask * 15)));
        }
        wait.leave("done here", at(100));
    });
    let waits = capture.named(WAITS_FOR_ROOM_EVENT);
    let said: Vec<&str> = waits
        .iter()
        .map(|beat| beat["waited_ms"].as_str())
        .collect();
    assert_eq!(said, ["0", "15000"], "{waits:?}");
}

#[test]
fn a_wait_withdrawn_while_it_asked_is_left_and_the_job_it_was_admitted_for_is_never_recorded() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(5));
    let (error, capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let asked_to_stop = std::cell::Cell::new(false);
        let withdrawn = || {
            asked_to_stop
                .get()
                .then(|| String::from("interrupted by signal 15"))
        };
        let mut wait = WaitForRoom::unless(&withdrawn);
        no_room(jobs.launch_or_wait(&fixture.needing(6), "owner", &mut wait, at(0)));
        fixture.os.set_available(gib(20));
        asked_to_stop.set(true);
        let error = jobs
            .launch_or_wait(&fixture.needing(6), "owner", &mut wait, at(15))
            .unwrap_err();
        assert_eq!(wait.state(), room_wait::State::Left);
        error
    });
    assert!(
        matches!(&error, Error::Withdrawn(why) if why == "interrupted by signal 15"),
        "{error:?}"
    );
    assert_eq!(fixture.count("SELECT count(*) FROM job"), 0);
    assert!(fixture.os.starts().is_empty());
    assert!(capture.named(LAUNCHED_EVENT).is_empty());
    assert!(capture.named(FOUND_ROOM_EVENT).is_empty());
    let left = capture.named(LEFT_WITHOUT_ROOM_EVENT);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0]["why"], "interrupted by signal 15");
    assert_eq!(left[0]["waited_ms"], "15000");
}

#[test]
fn a_wait_that_found_room_for_a_start_the_os_then_refuses_still_ended_by_finding_room() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(5));
    let (job, capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let mut wait = WaitForRoom::new();
        no_room(jobs.launch_or_wait(&fixture.needing(6), "owner", &mut wait, at(0)));
        fixture.os.set_available(gib(20));
        fixture.os.fail_start(StartError::Refused {
            runner: os::SERVICE_MANAGER,
            name: JobName::new(format!("{PREFIX}1")).unwrap(),
            message: String::from("no such directory"),
        });
        let job = jobs
            .launch_or_wait(&fixture.needing(6), "owner", &mut wait, at(15))
            .unwrap();
        assert_eq!(wait.state(), room_wait::State::Admitted);
        job
    });
    assert_eq!(job.state, State::Lost);
    let found = capture.named(FOUND_ROOM_EVENT);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["id"], job.id.0.to_string());
    assert!(capture.named(LEFT_WITHOUT_ROOM_EVENT).is_empty());
}

#[test]
fn job_room_hears_a_wait_for_one_beat_and_two_of_the_longest_polls() {
    assert_eq!(WAIT_HEARD_WITHIN, ROOM_LOG_EVERY + MAX_ROOM_POLL * 2);
    assert!(DEFAULT_ROOM_POLL <= MAX_ROOM_POLL);
}

#[test]
fn two_waits_in_one_process_are_told_apart() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(5));
    let ((), capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let (mut one, mut other) = (WaitForRoom::new(), WaitForRoom::new());
        no_room(jobs.launch_or_wait(&fixture.needing(6), "owner", &mut one, at(0)));
        no_room(jobs.launch_or_wait(&fixture.needing(6), "owner", &mut other, at(0)));
        one.leave("done here", at(1));
        other.leave("done here", at(1));
    });
    let waits = capture.named(WAITS_FOR_ROOM_EVENT);
    assert_eq!(waits.len(), 2);
    assert_ne!(waits[0]["wait"], waits[1]["wait"]);
}

#[test]
fn a_wait_that_is_left_is_logged_once_with_why_and_how_long_and_then_hears_nothing_more() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(5));
    let (refused, capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let request = Request {
            slots: vec![String::from("heavy")],
            ..fixture.needing(6)
        };
        let mut wait = WaitForRoom::new();
        no_room(jobs.launch_or_wait(&request, "owner", &mut wait, at(0)));
        no_room(jobs.launch_or_wait(&request, "owner", &mut wait, at(15)));
        wait.leave("no room within 20s", at(20));
        wait.leave("again", at(21));
        assert_eq!(wait.state(), room_wait::State::Left);
        fixture.os.set_available(gib(20));
        jobs.launch_or_wait(&request, "owner", &mut wait, at(30))
    });
    assert!(
        matches!(&refused, Err(Error::Illegal(illegal)) if illegal.to_string() == "room_wait: cannot refused while left"),
        "{refused:?}"
    );
    assert_eq!(fixture.count("SELECT count(*) FROM job"), 0);
    assert_eq!(capture.named(WAITS_FOR_ROOM_EVENT).len(), 1);
    let left = capture.named(LEFT_WITHOUT_ROOM_EVENT);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(
        left[0]["wait"],
        capture.named(WAITS_FOR_ROOM_EVENT)[0]["wait"]
    );
    assert_eq!(left[0]["why"], "no room within 20s");
    assert_eq!(left[0]["waited_ms"], "20000");
    assert_eq!(left[0]["waited_for"], "6.0 GiB of memory");
    assert!(capture.named(FOUND_ROOM_EVENT).is_empty());
}

#[test]
fn a_wait_dropped_while_it_waits_is_logged_as_left_at_its_last_refusal() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(5));
    let ((), capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let mut wait = WaitForRoom::new();
        no_room(jobs.launch_or_wait(&fixture.needing(6), "owner", &mut wait, at(0)));
        no_room(jobs.launch_or_wait(&fixture.needing(6), "owner", &mut wait, at(45)));
    });
    let left = capture.named(LEFT_WITHOUT_ROOM_EVENT);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0]["why"], CALLER_STOPPED_ASKING);
    assert_eq!(left[0]["waited_ms"], "45000");
}

#[test]
fn a_wait_for_a_tag_that_is_taken_meanwhile_is_left_with_that_error_though_there_is_still_no_room()
{
    let fixture = Fixture::new();
    fixture.os.set_available(gib(5));
    let (error, capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let tagged = |gib| Request {
            tag: Some(String::from("t1.a1.s2")),
            ..fixture.needing(gib)
        };
        let mut wait = WaitForRoom::new();
        no_room(jobs.launch_or_wait(&tagged(6), "owner", &mut wait, at(0)));
        jobs.launch(&tagged(1), "owner", at(1)).unwrap();
        let error = jobs
            .launch_or_wait(&tagged(6), "owner", &mut wait, at(15))
            .unwrap_err();
        assert_eq!(wait.state(), room_wait::State::Left);
        error
    });
    assert!(matches!(error, Error::TagTaken { .. }), "{error:?}");
    let left = capture.named(LEFT_WITHOUT_ROOM_EVENT);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0]["why"], error.to_string());
    assert!(capture.named(FOUND_ROOM_EVENT).is_empty());
}

#[test]
fn a_job_admitted_at_once_through_a_wait_logs_no_wait_at_all() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(20));
    let ((), capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let mut wait = WaitForRoom::new();
        jobs.launch_or_wait(&fixture.needing(6), "owner", &mut wait, at(0))
            .unwrap();
        assert_eq!(wait.began(), None);
    });
    for event in [
        WAITS_FOR_ROOM_EVENT,
        FOUND_ROOM_EVENT,
        LEFT_WITHOUT_ROOM_EVENT,
        REFUSED_EVENT,
    ] {
        assert!(capture.named(event).is_empty(), "{event}");
    }
    assert_eq!(capture.named(LAUNCHED_EVENT).len(), 1);
    assert_eq!(capture.named(LAUNCHED_EVENT)[0]["dir"], "/work");
}

#[test]
fn what_a_refusal_lacks_names_the_memory_the_full_slots_and_an_unreadable_machine() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(heavy_slots(1));
    fixture.os.set_available(gib(20));
    let heavy = Request {
        slots: vec![String::from("heavy")],
        ..fixture.needing(1)
    };
    let first = jobs.launch(&heavy, "lane", at(0)).unwrap();
    fixture.os.set(
        &first.name,
        Observed::Running {
            pid: 4,
            memory_in_use: None,
        },
    );
    let slot_only = no_room(jobs.launch(&heavy, "lane", at(1))).lacks();
    assert_eq!(slot_only.memory, None);
    assert_eq!(slot_only.to_string(), "the slot heavy");
    let both = no_room(jobs.launch(
        &Request {
            slots: vec![String::from("heavy")],
            ..fixture.needing(30)
        },
        "lane",
        at(2),
    ))
    .lacks();
    assert_eq!(both.to_string(), "30.0 GiB of memory, the slot heavy");
    assert_ne!(both, slot_only);
    fixture.os.unreachable("jammed");
    let unseen = no_room(jobs.launch(&fixture.needing(1), "lane", at(3))).lacks();
    assert!(unseen.unseen);
    assert_eq!(
        unseen.to_string(),
        "a reading of the jobs running on this machine, 1.0 GiB of memory"
    );
}

#[test]
fn a_unit_with_no_launch_time_holds_its_whole_need() {
    let service = Promised {
        slot_use: Default::default(),
        name: JobName::new("wf-0bad0001-1").unwrap(),
        started: true,
        memory_needed: Some(7 * GIB),
        slots: Vec::new(),
        held: Memory::Known { bytes: 500 * MIB },
        held_unread: None,
        peak: Some(HeldPeak {
            bytes: 500 * MIB,
            read_at: Timestamp::MAX,
            had_gap: false,
        }),
        with_files: WithFiles {
            in_use: Memory::Known { bytes: 500 * MIB },
            peak: Some(500 * MIB),
        },
        earlier_peak: Some(EarlierPeak {
            bytes: 500 * MIB,
            counts_files: false,
        }),
        earlier_curve: None,
        launched_at: None,
    };
    let promise = Promise::of(&service, 7 * GIB, at(3600), DEFAULT_MEMORY_SETTLE);
    assert_eq!(promise.expected.basis, Basis::NoLaunchTime);
    assert_eq!(promise.expected.size, 7 * GIB);
    assert_eq!(promise.held_back, 7 * GIB - 500 * MIB);
    assert_eq!(
        promise.expected.margin, 0,
        "a job counted at its declared need asks for no margin over it"
    );
    let room = Room {
        memory_pressure: None,
        memory_limit: None,
        disk: os::Disk {
            free: 40 * GIB,
            total: 100 * GIB,
        }
        .into(),
        available: gib(20),
        reserve: 3 * GIB,
        promised: vec![promise],
        in_use_by_jobs: 0,
        slots: Vec::new(),
        line: Vec::new(),
        unseen: None,
        end_by_themselves: Vec::new(),
    };
    assert_eq!(room.margin(), 0);
    assert_eq!(room.left(), Some(17 * GIB - (7 * GIB - 500 * MIB)));
}

#[test]
fn an_unstarted_job_holds_its_whole_need() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(20));
    jobs.launch(&fixture.needing(7), "lane", at(0)).unwrap();
    let room = jobs.room(at(3600)).unwrap();
    let promise = &room.promised[0];
    assert!(
        matches!(promise.expected.basis, Basis::Unread { .. }),
        "{:?}",
        promise.expected
    );
    assert_eq!(promise.expected.size, 7 * GIB);
    assert_eq!(promise.held_back, 7 * GIB);
    assert_eq!(
        promise.expected.margin, 0,
        "a job counted at its declared need asks for no margin over it"
    );
    assert_eq!(room.margin(), 0);
    assert_eq!(room.left(), Some(10 * GIB));
    jobs.launch(&fixture.needing(10), "lane", at(3600)).unwrap();
}

#[test]
fn a_late_peak_is_never_forgotten_when_current_use_falls() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(20));
    let first = jobs.launch(&fixture.needing(7), "lane", at(0)).unwrap();
    fixture.os.set(
        &first.name,
        Observed::Running {
            pid: 4,
            memory_in_use: None,
        },
    );
    fixture
        .os
        .set_held(&first.name, Memory::Known { bytes: 500 * MIB });
    fixture.os.set_peak(&first.name, 3 * GIB);
    let room = jobs.room(at(600)).unwrap();
    let promise = &room.promised[0];
    assert_eq!(promise.peak, Some(3 * GIB));
    assert_eq!(promise.expected.size, 3 * GIB);
    assert_eq!(promise.expected.margin, 3 * GIB / 2);
    assert_eq!(promise.held_back, 3 * GIB - 500 * MIB);
}

#[test]
fn a_settled_job_that_declared_less_than_it_has_shown_holds_what_it_has_shown() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(20));
    let job = jobs.launch(&fixture.needing(1), "lane", at(0)).unwrap();
    fixture.os.set(
        &job.name,
        Observed::Running {
            pid: 4,
            memory_in_use: None,
        },
    );
    fixture
        .os
        .set_held(&job.name, Memory::Known { bytes: IN_USE });
    fixture.os.set_peak(&job.name, PEAK);
    let room = jobs.room(at(200)).unwrap();
    let promise = &room.promised[0];
    assert_eq!(promise.needed, GIB);
    assert_eq!(promise.expected.size, PEAK);
    assert_eq!(promise.expected.basis, Basis::Shown { peak: PEAK });
    assert_eq!(promise.held_back, PEAK - IN_USE);
    assert!(promise.held_back > GIB, "{promise:?}");
}

const PEAK: u64 = 1843 * MIB;
const IN_USE: u64 = 737 * MIB;

fn settled(id: u32) -> Promise {
    let service = Promised {
        slot_use: Default::default(),
        name: JobName::new(format!("wf-0bad0001-{id}")).unwrap(),
        started: true,
        memory_needed: Some(4 * GIB),
        slots: Vec::new(),
        held: Memory::Known { bytes: IN_USE },
        held_unread: None,
        peak: Some(HeldPeak {
            bytes: PEAK,
            read_at: Timestamp::MAX,
            had_gap: false,
        }),
        with_files: WithFiles {
            in_use: Memory::Known { bytes: IN_USE },
            peak: Some(PEAK),
        },
        earlier_peak: None,
        earlier_curve: None,
        launched_at: Some(at(0)),
    };
    Promise::of(&service, 4 * GIB, at(3600), DEFAULT_MEMORY_SETTLE)
}

#[test]
fn six_settled_jobs_hold_one_margin_and_the_two_largest_returns_between_them_not_one_each() {
    let room = Room {
        memory_pressure: None,
        memory_limit: None,
        disk: os::Disk {
            free: 40 * GIB,
            total: 100 * GIB,
        }
        .into(),
        available: Memory::Known { bytes: 18 * GIB },
        reserve: 3 * GIB,
        promised: (1..=6).map(settled).collect(),
        in_use_by_jobs: 0,
        slots: Vec::new(),
        line: Vec::new(),
        unseen: None,
        end_by_themselves: Vec::new(),
    }
    .holding_only_the_largest_returns();
    assert_eq!(room.held_for_others(), 2 * (PEAK - IN_USE));
    assert_eq!(room.margin(), margin_for(PEAK));
    assert_eq!(room.margin(), PEAK / 2);
    assert_eq!(
        room.left(),
        Some(18 * GIB - 3 * GIB - 2 * (PEAK - IN_USE) - PEAK / 2)
    );
}

#[test]
fn the_incidents_room_admits_a_4_gib_first_run_beside_six_settled_jobs_that_declared_4_gib() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let available = 18125 * MIB;
    fixture.os.set_available(Memory::Known { bytes: available });
    let fan = |n: u32| Request {
        command: vec![String::from("fan"), format!("part-{n}")],
        ..fixture.needing(4)
    };
    for n in 0..6 {
        let second = i64::from(n) * 200;
        let job = jobs.launch(&fan(n), "lane", at(second)).unwrap();
        fixture.os.set(
            &job.name,
            Observed::Running {
                pid: 4,
                memory_in_use: None,
            },
        );
        fixture
            .os
            .set_held(&job.name, Memory::Known { bytes: IN_USE });
        fixture.os.set_peak(&job.name, PEAK);
    }
    let room = jobs.room(at(1400)).unwrap();
    assert_eq!(room.promised.len(), 6);
    let left = available - 3 * GIB - 2 * (PEAK - IN_USE) - PEAK / 2;
    assert_eq!(room.left(), Some(left));
    assert!(left > 7 * GIB, "{}", bytes_in_words(left));
    jobs.launch(&fan(6), "lane", at(1400)).unwrap();
}

#[test]
fn five_commands_start_beside_thirteen_settled_first_runs_that_are_each_below_their_own_peak() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(31));
    let fan = |n: u32, needed: u64| Request {
        command: vec![String::from("fan"), format!("part-{n}")],
        ..fixture.needing(needed)
    };
    for n in 0..13 {
        let job = jobs
            .launch(&fan(n, 2), "lane", at(i64::from(n) * 200))
            .unwrap();
        fixture.os.set(&job.name, running_using(None));
        fixture
            .os
            .set_held(&job.name, Memory::Known { bytes: IN_USE });
        fixture.os.set_peak(&job.name, PEAK);
    }
    fixture
        .os
        .set_available(Memory::Known { bytes: 16281 * MIB });
    let room = jobs.room(at(3600)).unwrap();
    assert_eq!(room.held_for_others(), 2 * (PEAK - IN_USE));
    let not_held = room
        .promised
        .iter()
        .filter(|promise| promise.held_back == 0 && promise.return_not_held == PEAK - IN_USE);
    assert_eq!(not_held.count(), 11);
    for (n, needed) in (13..).zip([1, 1, 1, 1, 2]) {
        jobs.launch(&fan(n, needed), "lane", at(3600)).unwrap();
    }
}

#[test]
fn the_returns_held_are_the_two_largest_and_a_job_settling_or_with_a_curve_keeps_its_own() {
    let using = |id: u32, peak: u64, launched: i64, curve: Option<&str>| {
        let service = Promised {
            slot_use: Default::default(),
            name: JobName::new(format!("wf-0bad0001-{id}")).unwrap(),
            started: true,
            memory_needed: Some(GIB),
            slots: Vec::new(),
            held: Memory::Known { bytes: GIB },
            held_unread: None,
            peak: Some(HeldPeak {
                bytes: peak,
                read_at: Timestamp::MAX,
                had_gap: false,
            }),
            with_files: WithFiles {
                in_use: Memory::Known { bytes: GIB },
                peak: Some(peak),
            },
            earlier_peak: Some(EarlierPeak {
                bytes: GIB,
                counts_files: false,
            }),
            earlier_curve: curve.map(|curve| os::Curve::parse(curve).unwrap()),
            launched_at: Some(at(launched)),
        };
        Promise::of(&service, GIB, at(3600), DEFAULT_MEMORY_SETTLE)
    };
    let curve = format!("0:{},90:0", 5 * GIB);
    let room = Room {
        memory_pressure: None,
        memory_limit: None,
        disk: os::Disk {
            free: 40 * GIB,
            total: 100 * GIB,
        }
        .into(),
        available: Memory::Known { bytes: 60 * GIB },
        reserve: 3 * GIB,
        promised: vec![
            using(1, 2 * GIB, 0, None),
            using(2, 4 * GIB, 0, None),
            using(3, 3 * GIB, 0, None),
            using(4, 2 * GIB, 3590, None),
            using(5, 2 * GIB, 0, Some(&curve)),
        ],
        in_use_by_jobs: 0,
        slots: Vec::new(),
        line: Vec::new(),
        unseen: None,
        end_by_themselves: Vec::new(),
    }
    .holding_only_the_largest_returns();
    let held: Vec<(u64, u64)> = room
        .promised
        .iter()
        .map(|promise| (promise.held_back / GIB, promise.return_not_held / GIB))
        .collect();
    assert_eq!(held, [(0, 1), (3, 0), (2, 0), (1, 0), (4, 0)]);
}

#[test]
fn ten_jobs_that_each_peak_at_1_8_gib_fit_a_machine_with_19_3_gib_for_jobs() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(30));
    let earlier = jobs.launch(&fixture.needing(4), "lane", at(0)).unwrap();
    fixture.os.set(&earlier.name, peaked(PEAK, 5));
    jobs.observe(earlier.id, at(5)).unwrap();
    fixture.os.set_available(Memory::Known {
        bytes: 3 * GIB + 19763 * MIB,
    });
    for second in 10..20 {
        let job = jobs
            .launch(&fixture.needing(4), "lane", at(second))
            .unwrap_or_else(|error| panic!("job {} of ten: {error}", second - 9));
        fixture.os.set(
            &job.name,
            Observed::Running {
                pid: 4,
                memory_in_use: None,
            },
        );
        fixture.os.set_held(&job.name, Memory::Known { bytes: 0 });
    }
    no_room(jobs.launch(&fixture.needing(4), "lane", at(20)));
}

#[test]
fn an_incoming_job_whose_earlier_peak_is_above_its_declared_need_is_counted_at_the_peak() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(30));
    let earlier = jobs.launch(&fixture.needing(1), "lane", at(0)).unwrap();
    fixture.os.set(&earlier.name, peaked(3 * GIB, 5));
    jobs.observe(earlier.id, at(5)).unwrap();
    fixture.os.set_available(Memory::Known {
        bytes: 3 * GIB + 4 * GIB,
    });
    let refused = no_room(jobs.launch(&fixture.needing(1), "lane", at(10)));
    let expected = refused.expected.clone().unwrap();
    assert_eq!(expected.size, 3 * GIB);
    assert_eq!(expected.margin, 3 * GIB / 2);
    assert!(
        refused
            .to_string()
            .starts_with("no room: it declared 1.0 GiB and needs 3.0 GiB free, as earlier runs of its command peaked at 3.0 GiB (the files the system keeps in memory for it are counted too, as none of those runs was read at least every 10s from launch to end), and 2.5 GiB is left to admit into"),
        "{refused}"
    );
    fixture.os.set_available(Memory::Known {
        bytes: 3 * GIB + 4 * GIB + GIB / 2,
    });
    jobs.launch(&fixture.needing(1), "lane", at(11)).unwrap();
}

#[test]
fn a_job_that_ended_holds_nothing_for_itself() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_available(gib(14));
    let first = jobs.launch(&fixture.needing(8), "lane", at(0)).unwrap();
    no_room(jobs.launch(&fixture.needing(8), "lane", at(1)));
    fixture
        .os
        .set(&first.name, ended(How::Exited { code: 0 }, 2));
    jobs.observe(first.id, at(2)).unwrap();
    jobs.launch(&fixture.needing(8), "lane", at(3)).unwrap();
}

#[test]
fn unknown_availability_admits_nothing_and_an_unknown_holding_holds_the_whole_need() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let refused = no_room(jobs.launch(&fixture.needing(1), "lane", at(0)));
    assert_eq!(refused.room.left(), None);
    assert!(
        refused
            .to_string()
            .contains("and nothing is left to admit into: unknown ("),
        "{refused}"
    );
    fixture.os.set_available(gib(20));
    let first = jobs.launch(&fixture.needing(8), "lane", at(1)).unwrap();
    fixture.os.set(
        &first.name,
        Observed::Running {
            pid: 4,
            memory_in_use: None,
        },
    );
    let refused = no_room(jobs.launch(&fixture.needing(10), "lane", at(2)));
    assert!(matches!(
        refused.room.promised[0].held,
        Memory::Unknown { .. }
    ));
    assert_eq!(refused.room.held_for_others(), 8 * GIB);
}

#[test]
fn a_job_with_no_need_is_admitted_at_once_and_holds_nothing_for_itself() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    jobs.launch(&fixture.request(), "lane", at(0)).unwrap();
    assert!(
        !fixture
            .os
            .calls()
            .iter()
            .any(|call| matches!(call, Call::MemoryAvailable | Call::MemoryHeld(_)))
    );
    fixture.os.set_available(gib(4));
    jobs.launch(&fixture.needing(1), "lane", at(1)).unwrap();
}

#[test]
fn the_reserve_is_the_policys() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(jobs::Policy {
        memory_reserve: 0,
        ..jobs::Policy::default()
    });
    fixture.os.set_available(gib(1));
    jobs.launch(&fixture.needing(1), "lane", at(0)).unwrap();
}

const OTHER_STORE_ID: u128 = 0x0190_0000_0000_7000_8000_0000_0bee_f002;

impl Fixture {
    fn other_store(&self) -> Store {
        Store::open(
            &self.dir.path().join("other.db"),
            Uuid::from_u128(OTHER_STORE_ID),
        )
        .unwrap()
    }

    fn taking(&self, slots: &[&str]) -> Request {
        Request {
            slots: slots.iter().map(|slot| (*slot).to_owned()).collect(),
            ..self.request()
        }
    }
}

fn heavy_slots(capacity: u32) -> jobs::Policy {
    jobs::Policy {
        slots: BTreeMap::from([(String::from("heavy"), capacity)]),
        ..jobs::Policy::default()
    }
}

#[test]
fn a_job_from_another_store_with_a_promise_counts_against_the_room() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(16));
    let mut other_store = fixture.other_store();
    let theirs = Jobs::new(&mut other_store, &fixture.os)
        .launch(&fixture.needing(10), "other factory", at(0))
        .unwrap();
    fixture.os.set_held(&theirs.name, gib(1));
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let refused = no_room(jobs.launch(&fixture.needing(10), "lane", at(1)));
    assert_eq!(refused.room.promised.len(), 1);
    let promise = &refused.room.promised[0];
    assert_eq!(promise.name, theirs.name);
    assert_eq!(promise.ours, None, "another store's job is not ours");
    assert_eq!(promise.held_back, 9 * GIB);
    assert_eq!(refused.room.left(), Some(4 * GIB));
    assert_eq!(fixture.count("SELECT count(*) FROM job"), 0);
    jobs.launch(&fixture.needing(4), "lane", at(2)).unwrap();
    let room = jobs.room(at(2)).unwrap();
    let ours: Vec<Option<JobId>> = room.promised.iter().map(|promise| promise.ours).collect();
    assert_eq!(ours, vec![None, Some(JobId(1))]);
}

#[test]
fn a_promise_is_read_from_the_running_job_so_it_ends_when_the_job_does() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(16));
    let mut other_store = fixture.other_store();
    let theirs = Jobs::new(&mut other_store, &fixture.os)
        .launch(&fixture.needing(10), "other factory", at(0))
        .unwrap();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    no_room(jobs.launch(&fixture.needing(10), "lane", at(1)));
    fixture
        .os
        .set(&theirs.name, ended(How::Exited { code: 0 }, 2));
    jobs.launch(&fixture.needing(10), "lane", at(3)).unwrap();
}

struct SlowToRead {
    os: Scripted,
    takes: Duration,
    reading: Mutex<u32>,
    most_at_once: Mutex<u32>,
}

impl Os for SlowToRead {
    fn runner_name(&self) -> &'static str {
        self.os.runner_name()
    }

    fn job_of_process(&self, pid: u32) -> Option<JobName> {
        self.os.job_of_process(pid)
    }

    fn admits(&self) -> &os::Admits {
        self.os.admits()
    }

    fn memory_total(&self) -> Memory {
        self.os.memory_total()
    }

    fn environment(&self) -> Result<std::collections::BTreeMap<String, String>, Unreachable> {
        self.os.environment()
    }

    fn start(&self, spec: &JobSpec) -> Result<(), StartError> {
        self.os.start(spec)
    }

    fn observe(&self, name: &JobName) -> Observed {
        self.os.observe(name)
    }

    fn stop(&self, name: &JobName) -> Result<(), Unreachable> {
        self.os.stop(name)
    }

    fn forget(&self, name: &JobName, stop_timeout: Option<Duration>) -> Result<(), ForgetError> {
        self.os.forget(name, stop_timeout)
    }

    fn names(&self, prefix: &str) -> Result<Vec<JobName>, Unreachable> {
        self.os.names(prefix)
    }

    fn memory_available(&self) -> Memory {
        {
            let mut reading = self.reading.lock().unwrap();
            *reading += 1;
            let mut most = self.most_at_once.lock().unwrap();
            *most = (*most).max(*reading);
        }
        std::thread::sleep(self.takes);
        *self.reading.lock().unwrap() -= 1;
        self.os.memory_available()
    }

    fn cores(&self) -> Cores {
        self.os.cores()
    }

    fn memory_held(&self, name: &JobName) -> Memory {
        self.os.memory_held(name)
    }

    fn cpu_used(&self, name: &JobName) -> Result<Option<Duration>, Unreachable> {
        self.os.cpu_used(name)
    }

    fn asleep(&self, name: &JobName) -> Option<Duration> {
        self.os.asleep(name)
    }

    fn waits_for_folder(&self, name: &JobName) -> Result<Option<os::HeldFolder>, String> {
        self.os.waits_for_folder(name)
    }

    fn held_peak(&self, name: &JobName) -> Option<HeldPeak> {
        self.os.held_peak(name)
    }

    fn keep_held_peak(&self, name: &JobName, peak: Option<HeldPeak>) -> Result<(), Unreachable> {
        self.os.keep_held_peak(name, peak)
    }

    fn promised(&self) -> Result<Vec<Promised>, Unreachable> {
        self.os.promised()
    }

    fn reserved(&self) -> Result<Vec<Reserved>, Unreachable> {
        self.os.reserved()
    }

    fn line(&self) -> Result<Vec<InLine>, Unreachable> {
        self.os.line()
    }

    fn admission(&self) -> Result<Admission, NotAdmitted> {
        self.os.admission()
    }
}

fn while_it_is_launching(
    launcher: &Scripted,
    path: PathBuf,
    acts: impl Fn(&mut Jobs<'_>, JobId) + Send + Sync + 'static,
) {
    launcher.on_start(move |_| {
        let not_there_yet = Scripted::new();
        let mut store = Store::open(&path, Uuid::from_u128(STORE_ID)).unwrap();
        let mut others = Jobs::new(&mut store, &not_there_yet);
        let launching = others.list(None).unwrap()[0].id;
        acts(&mut others, launching);
        Vec::new()
    });
}

#[test]
fn time_spent_waiting_for_admission_is_not_taken_from_the_time_a_launch_may_take() {
    let fixture = Fixture::new();
    let machine = SlowToRead {
        os: Scripted::new(),
        takes: Duration::from_millis(1100),
        reading: Mutex::new(0),
        most_at_once: Mutex::new(0),
    };
    machine.os.set_available(gib(13));
    while_it_is_launching(&machine.os, fixture.path(), |others, launching| {
        assert_eq!(
            others.observe(launching, at(31)).unwrap().state,
            State::Launching,
            "asked for at 0 and admitted a second later, so at 31 it has been launching for 30"
        );
    });
    let mut store = fixture.store();
    let job = Jobs::new(&mut store, &machine)
        .launch(&fixture.needing(10), "lane", at(0))
        .unwrap();
    assert_eq!(job.state, State::Launching);
    assert!(job.launched_at >= at(1), "{}", job.launched_at);
}

#[test]
fn a_wait_whose_first_read_of_the_machine_is_slow_is_still_counted_from_when_it_asked() {
    let fixture = Fixture::new();
    let machine = SlowToRead {
        os: Scripted::new(),
        takes: Duration::from_millis(1100),
        reading: Mutex::new(0),
        most_at_once: Mutex::new(0),
    };
    machine.os.set_available(gib(1));
    let mut store = fixture.store();
    let mut wait = WaitForRoom::new();
    let refused = Jobs::new(&mut store, &machine).launch_or_wait(
        &fixture.needing(10),
        "lane",
        &mut wait,
        at(0),
    );
    assert!(matches!(refused, Err(Error::NoRoom(_))), "{refused:?}");
    assert_eq!(wait.began(), Some(at(0)));
}

#[test]
fn a_job_stopped_while_its_launch_waited_for_an_answer_is_not_left_running() {
    let fixture = Fixture::new();
    while_it_is_launching(&fixture.os, fixture.path(), |others, launching| {
        others
            .stop(launching, "owner", "not needed", at(1))
            .unwrap();
        assert_eq!(
            others.observe(launching, at(2)).unwrap().state,
            State::Stopped
        );
    });
    let mut store = fixture.store();
    let job = Jobs::new(&mut store, &fixture.os)
        .launch(&fixture.request(), "owner", at(0))
        .unwrap();
    assert_eq!(job.state, State::Stopped);
    assert_eq!(fixture.os.forgets(), vec![job.name]);
}

#[test]
fn two_admissions_on_one_machine_never_overlap_so_two_factories_are_not_promised_the_same_memory() {
    let fixture = Fixture::new();
    let machine = SlowToRead {
        os: Scripted::new(),
        takes: Duration::from_millis(150),
        reading: Mutex::new(0),
        most_at_once: Mutex::new(0),
    };
    machine.os.set_available(gib(13));
    let both_ready = std::sync::Barrier::new(2);
    let results: Vec<Result<Job, Error>> = std::thread::scope(|scope| {
        let launches: Vec<_> = [fixture.store(), fixture.other_store()]
            .into_iter()
            .map(|mut store| {
                let (machine, both_ready, request) = (&machine, &both_ready, fixture.needing(10));
                scope.spawn(move || {
                    both_ready.wait();
                    Jobs::new(&mut store, machine).launch(&request, "lane", at(0))
                })
            })
            .collect();
        launches
            .into_iter()
            .map(|launch| launch.join().unwrap())
            .collect()
    });
    assert_eq!(*machine.most_at_once.lock().unwrap(), 1);
    let admitted = results.iter().filter(|result| result.is_ok()).count();
    assert_eq!(admitted, 1, "{results:?}");
    let refused = results
        .into_iter()
        .find_map(|result| match result {
            Err(Error::NoRoom(no_room)) => Some(no_room),
            _ => None,
        })
        .unwrap();
    assert_eq!(refused.room.promised.len(), 1);
    assert_eq!(machine.os.starts().len(), 1);
}

fn while_the_first_launch_stalls(fixture: &Fixture, first: &Request, meanwhile: impl FnOnce()) {
    let (asked, was_asked) = std::sync::mpsc::channel();
    let (answers, answered) = std::sync::mpsc::channel::<()>();
    let stall = Mutex::new(Some((asked, answered)));
    fixture.os.before_start(move |_| {
        let stalls = stall.lock().unwrap().take();
        if let Some((asked, answered)) = stalls {
            asked.send(()).unwrap();
            let _ = answered.recv_timeout(Duration::from_secs(30));
        }
    });
    let mut store = fixture.other_store();
    std::thread::scope(|scope| {
        let launch = scope.spawn(|| {
            Jobs::new(&mut store, &fixture.os)
                .with_policy(heavy_slots(1))
                .launch(first, "other factory", at(0))
        });
        was_asked.recv_timeout(Duration::from_secs(30)).unwrap();
        meanwhile();
        drop(answers);
        launch.join().unwrap().unwrap();
    });
}

#[test]
fn a_launch_the_service_manager_stalls_holds_its_memory_and_slots_and_not_the_admission_lock() {
    let fixture = Fixture::new();
    fixture.os.set_admission_wait(Duration::ZERO);
    fixture.os.set_available(gib(16));
    let stalled = Request {
        slots: vec![String::from("heavy")],
        ..fixture.needing(10)
    };
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(heavy_slots(1));
    while_the_first_launch_stalls(&fixture, &stalled, || {
        assert!(fixture.os.starts().is_empty(), "nothing has started yet");
        let refused = no_room(jobs.launch(&fixture.needing(10), "lane", at(1)));
        assert_eq!(refused.lock_busy, None, "{refused}");
        assert_eq!(refused.room.promised.len(), 1);
        assert_eq!(refused.room.promised[0].held_back, 10 * GIB);
        assert_eq!(refused.room.left(), Some(3 * GIB));
        let refused = no_room(jobs.launch(&fixture.taking(&["heavy"]), "lane", at(1)));
        assert!(
            refused.to_string().contains("the slot heavy is full"),
            "{refused}"
        );
        jobs.launch(&fixture.needing(3), "lane", at(1)).unwrap();
        assert_eq!(fixture.os.starts().len(), 1);
    });
    assert_eq!(fixture.os.reserved(), Ok(Vec::new()));
    let room = jobs.room(at(2)).unwrap();
    assert_eq!(room.promised.len(), 2, "each job is counted once");
    assert_eq!(room.slot("heavy").held_by.len(), 1);
}

#[test]
fn a_stalled_launch_is_counted_at_its_commands_earlier_peak_as_it_was_admitted() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(20));
    let mut other_store = fixture.other_store();
    let mut theirs = Jobs::new(&mut other_store, &fixture.os);
    let earlier = theirs
        .launch(&fixture.needing(1), "other factory", at(-100))
        .unwrap();
    fixture.os.set(
        &earlier.name,
        Observed::Ended(End {
            how: How::Exited { code: 0 },
            ended_at: Some(at(-50)),
            memory_peak: Some(8 * GIB),
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        }),
    );
    theirs.observe(earlier.id, at(-50)).unwrap();
    drop(other_store);
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    while_the_first_launch_stalls(&fixture, &fixture.needing(1), || {
        let refused = no_room(jobs.launch(&fixture.needing(8), "lane", at(1)));
        let promise = &refused.room.promised[0];
        assert_eq!(promise.expected.basis, Basis::EarlierRuns { peak: 8 * GIB });
        assert_eq!(promise.held_back, 8 * GIB);
        assert_eq!(refused.room.margin(), margin_for(8 * GIB));
    });
}

#[test]
fn a_launch_that_fails_gives_back_the_memory_and_slots_it_had_reserved() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(13));
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(heavy_slots(1));
    let all = Request {
        slots: vec![String::from("heavy")],
        ..fixture.needing(10)
    };
    let refuses = Mutex::new(true);
    fixture.os.refuse_start(move |spec| {
        std::mem::take(&mut *refuses.lock().unwrap()).then(|| StartError::Refused {
            runner: os::SERVICE_MANAGER,
            name: spec.name.clone(),
            message: String::from("no"),
        })
    });
    let (failed, capture) = captured(|| jobs.launch(&all, "lane", at(0)).unwrap());
    assert_eq!(failed.state, State::Lost);
    assert_eq!(fixture.os.reserved(), Ok(Vec::new()));
    let ended = capture.named(jobs::RESERVATION_ENDED_EVENT);
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["event"], "launch_failed");
    assert_eq!(ended[0]["to"], "given_back");
    assert!(jobs.room(at(0)).unwrap().promised.is_empty());
    let started = jobs.launch(&all, "lane", at(0)).unwrap();
    assert_eq!(started.state, State::Launching);
}

#[test]
fn a_refusal_because_the_lock_was_busy_says_so_and_not_that_there_is_no_room() {
    let fixture = Fixture::new();
    fixture.os.set_admission_wait(Duration::ZERO);
    fixture.os.set_available(gib(40));
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let held = fixture.os.admission().unwrap();
    let mut wait = WaitForRoom::new();
    let refused = no_room(jobs.launch_or_wait(&fixture.needing(1), "lane", &mut wait, at(0)));
    assert_eq!(
        refused.to_string(),
        "the machine's admission lock was busy: another admission held the gate for 0ns"
    );
    let lacks = refused.lacks();
    assert_eq!((lacks.memory, lacks.unseen), (None, false));
    assert_eq!(
        lacks.to_string(),
        "its turn at the machine's admission lock"
    );
    assert_eq!(wait.state(), room_wait::State::Waiting);
    drop(held);
    jobs.launch_or_wait(&fixture.needing(1), "lane", &mut wait, at(15))
        .unwrap();
}

const LAUNCHES_UNTIL_KILLED: &str = "WF_TEST_LAUNCHES_UNTIL_KILLED_IN";
const LAUNCHES_UNDER: &str = "WF_TEST_LAUNCHES_UNDER";
const ASKED: &str = "asked";

fn program_in(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    os::write_program(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    path
}

fn thirteen_gib_are_available_in(dir: &std::path::Path) -> PathBuf {
    let meminfo = dir.join(os::MEMINFO_IN_ITS_FOLDER);
    std::fs::write(&meminfo, "MemTotal: 1 kB\nMemAvailable: 13631488 kB\n").unwrap();
    meminfo
}

fn machine_in(dir: &std::path::Path, systemd_run: &str, systemctl: &str) -> Systemd {
    Systemd::new()
        .with_systemctl(program_in(dir, "systemctl", systemctl))
        .with_systemd_run(program_in(dir, "systemd-run", systemd_run))
        .with_meminfo(thirteen_gib_are_available_in(dir))
        .admitting_apart_in(dir)
}

fn supervised_in(dir: &std::path::Path) -> Supervised {
    Supervised::new()
        .by_the_program(env!("CARGO_BIN_EXE_supervise-job-of-jobs"))
        .admitting_apart_in(dir)
}

fn that_every_runner_can_run(request: Request, dir: &std::path::Path) -> Request {
    std::fs::create_dir(&request.output_dir).unwrap();
    Request {
        command: vec![String::from("true")],
        dir: dir.to_owned(),
        memory_max: None,
        ..request
    }
}

fn with_a_prompt(request: Request, ending: &str) -> Request {
    let prompt = format!("{}{ending}", "Greet the world.\n".repeat(4_200));
    assert!(prompt.len() > 70_000);
    Request {
        command: ["claude", &prompt, "--model", "opus"]
            .map(String::from)
            .into(),
        ..request
    }
}

#[test]
fn a_launch_with_a_long_prompt_logs_little_of_it_and_its_row_keeps_it_whole() {
    let fixture = Fixture::new();
    let machine = machine_in(fixture.dir.path(), "exit 0", "exit 0");
    let request = with_a_prompt(fixture.request(), "");
    let (job, capture) = captured(|| {
        let mut store = fixture.store();
        Jobs::new(&mut store, &machine)
            .launch(&request, "lane", at(0))
            .unwrap()
    });
    assert_eq!(job.state, State::Launching);
    let mut store = fixture.store();
    let (kept, _) = Jobs::new(&mut store, &machine).show(job.id).unwrap();
    assert_eq!(kept.spec.command, request.command);
    let argv = &capture.named(LAUNCHED_EVENT)[0]["argv"];
    assert!(argv.ends_with(r#", "--model", "opus"]"#), "{argv}");
    let starts = capture
        .named("os.run")
        .into_iter()
        .filter(|call| !call["command"].contains("set-property"));
    assert_eq!(starts.count(), 1);
    let logged = capture.0.lock().unwrap();
    let bytes: usize = logged
        .iter()
        .map(|(name, fields)| name.len() + serde_json::to_string(fields).unwrap().len())
        .sum();
    assert!(
        bytes < 2_000,
        "log commands through os::logged_argv: {bytes} bytes in {logged:#?}"
    );
}

#[test]
fn a_system_that_refuses_the_slice_starts_every_job_without_it_and_the_log_says_so_once() {
    let fixture = Fixture::new();
    let machine = machine_in(
        fixture.dir.path(),
        "case \"$*\" in *--slice=*) echo 'Unit wf.slice is masked.' >&2; exit 1;; esac",
        "case \"$*\" in *wf.slice*) echo 'Unit wf.slice is masked.' >&2; exit 1;; esac",
    );
    let (states, capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &machine);
        [0, 1].map(|second| {
            jobs.launch(&fixture.request(), "lane", at(second))
                .unwrap()
                .state
        })
    });
    assert_eq!(states, [State::Launching, State::Launching]);
    let told = capture.named("os.jobs_slice_refused");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0]["why"].contains("masked"), "{told:?}");
}

#[test]
fn a_start_refused_for_another_reason_than_the_slice_is_not_tried_again() {
    let fixture = Fixture::new();
    let machine = machine_in(
        fixture.dir.path(),
        "echo 'Failed to find executable claude' >&2; exit 1",
        "exit 0",
    );
    let (job, capture) = captured(|| {
        let mut store = fixture.store();
        Jobs::new(&mut store, &machine)
            .launch(&fixture.request(), "lane", at(0))
            .unwrap()
    });
    assert_eq!(job.state, State::Lost);
    assert_eq!(capture.named("os.launch")[0]["tries"], "1");
    assert!(capture.named("os.jobs_slice_refused").is_empty());
}

#[test]
fn a_launch_that_fails_logs_little_of_a_long_prompt() {
    let fixture = Fixture::new();
    let machine = machine_in(fixture.dir.path(), "exit 0", "exit 0")
        .with_systemd_run("/nonexistent/systemd-run");
    let request = with_a_prompt(fixture.request(), "");
    let (job, capture) = captured(|| {
        let mut store = fixture.store();
        Jobs::new(&mut store, &machine)
            .launch(&request, "lane", at(0))
            .unwrap()
    });
    assert_eq!(job.state, State::Lost);
    for (name, fields) in capture.0.lock().unwrap().iter() {
        for (field, value) in fields {
            assert!(value.len() < 1_500, "{name} {field}: {value}");
        }
    }
}

#[test]
fn a_refusal_and_a_wait_log_a_long_prompt_as_its_launch_does_and_tell_two_prompts_apart() {
    let fixture = Fixture::new();
    let argv_of = |ending: &str| {
        let request = with_a_prompt(fixture.needing(6), ending);
        let ((), capture) = captured(|| {
            let mut store = fixture.store();
            let mut jobs = Jobs::new(&mut store, &fixture.os);
            fixture.os.set_available(gib(5));
            no_room(jobs.launch(&request, "lane", at(0)));
            let mut wait = WaitForRoom::new();
            no_room(jobs.launch_or_wait(&request, "lane", &mut wait, at(0)));
            fixture.os.set_available(gib(40));
            jobs.launch_or_wait(&request, "lane", &mut wait, at(15))
                .unwrap();
        });
        let argvs: BTreeSet<String> = [
            REFUSED_EVENT,
            WAITS_FOR_ROOM_EVENT,
            FOUND_ROOM_EVENT,
            LAUNCHED_EVENT,
        ]
        .iter()
        .map(|event| capture.named(event)[0]["argv"].clone())
        .collect();
        assert_eq!(argvs.len(), 1, "{argvs:?}");
        argvs.into_iter().next().unwrap()
    };
    let one = argv_of("one");
    assert!(one.len() < 1_000, "{one}");
    assert_ne!(one, argv_of("two"));
}

#[test]
fn a_launch_made_only_to_be_killed_by_the_test_that_starts_it() {
    let Some(dir) = std::env::var_os(LAUNCHES_UNTIL_KILLED).map(PathBuf::from) else {
        return;
    };
    let stalls = program_in(
        &dir,
        "stalls",
        &format!("touch {}/{ASKED}\nexec sleep 30", dir.display()),
    );
    let machine: Box<dyn Os> = if std::env::var(LAUNCHES_UNDER).unwrap() == os::JOB_SUPERVISOR {
        Box::new(supervised_in(&dir).by_the_program(stalls))
    } else {
        Box::new(machine_in(&dir, "exit 0", "exit 0").with_systemd_run(stalls))
    };
    let fixture = Fixture::new();
    let mut store = fixture.other_store();
    let request = that_every_runner_can_run(fixture.needing(10), &dir);
    let _ = Jobs::new(&mut store, &*machine).launch(&request, "killed", at(0));
}

#[test]
fn a_launcher_killed_before_its_job_started_gives_back_what_it_reserved_once_its_launch_is_too_old()
{
    let shared = tempfile::tempdir().unwrap();
    let machine = machine_in(shared.path(), "exit 0", "exit 0");
    a_killed_launcher_gives_back_what_it_reserved(shared.path(), &machine);
}

#[test]
fn a_launcher_killed_before_its_job_started_gives_it_back_under_the_job_supervisor_too() {
    let shared = tempfile::tempdir().unwrap();
    thirteen_gib_are_available_in(shared.path());
    a_killed_launcher_gives_back_what_it_reserved(shared.path(), &supervised_in(shared.path()));
}

fn a_killed_launcher_gives_back_what_it_reserved(shared: &std::path::Path, machine: &dyn Os) {
    let mut launcher = command_in_world(std::env::args_os().next().unwrap(), shared)
        .args([
            "--exact",
            "a_launch_made_only_to_be_killed_by_the_test_that_starts_it",
        ])
        .env(LAUNCHES_UNTIL_KILLED, shared)
        .env(LAUNCHES_UNDER, machine.runner_name())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let asked = shared.join(ASKED);
    let mut looks_left = 1500;
    while !asked.exists() && looks_left > 0 {
        looks_left -= 1;
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(asked.exists(), "the launcher never asked for its job");
    assert!(!machine.reserved().unwrap()[0].launcher_gone);
    launcher.kill().unwrap();
    launcher.wait().unwrap();
    assert!(machine.reserved().unwrap()[0].launcher_gone);
    assert_eq!(
        machine.promised(),
        Ok(Vec::new()),
        "only the reservation holds the memory now"
    );

    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, machine);
    let request = that_every_runner_can_run(fixture.needing(10), shared);
    let refused = no_room(jobs.launch(&request, "lane", at(30)));
    assert_eq!(
        refused.room.promised.len(),
        1,
        "the job runner may still start what a killed launcher asked it for"
    );
    let (launched, capture) = captured(|| jobs.launch(&request, "lane", at(31)));
    let launched = launched.unwrap();
    assert_eq!(launched.state, State::Launching, "{:?}", launched.ending);
    let ended = capture.named(jobs::RESERVATION_ENDED_EVENT);
    assert_eq!(ended[0]["event"], "launcher_gone");
    assert_eq!(ended[0]["to"], "given_back");
    assert_eq!(machine.reserved(), Ok(Vec::new()));
}

fn first_job_shown(admitted_in: &str, active: &str, sub: &str, exec_main_code: u8) -> String {
    format!(
        "Id={PREFIX}1.service
LoadState=loaded
ActiveState={active}
SubState={sub}
MainPID=0
Result=success
ExecMainCode={exec_main_code}
ExecMainStatus=0
MemoryCurrent=[not set]
MemoryPeak=[not set]
Environment={}={admitted_in} WF_MEMORY_NEEDED={} WF_SLOTS=heavy
",
        os::ADMITTED_IN_ENV,
        10 * GIB
    )
}

#[test]
fn a_stalled_launch_found_loaded_but_still_queued_holds_its_memory_and_slots_until_its_job_ends() {
    let shared = tempfile::tempdir().unwrap();
    let dir = shared.path().display();
    let shown = shared.path().join("shown");
    let machine = machine_in(
        shared.path(),
        &format!("[ -e {dir}/looked ] || exec sleep 60"),
        &format!(
            "case \"$*\" in *{PREFIX}1.service) touch {dir}/looked;; esac\n[ ! -e {dir}/looked ] || cat {dir}/shown"
        ),
    )
    .with_limit(WAITS_FOR_A_FAKE_THAT_ANSWERS)
    .with_launch_limits(LaunchLimits {
        first_try: GIVES_UP,
        look: WAITS_FOR_A_FAKE_THAT_ANSWERS,
        second_try: WAITS_FOR_A_FAKE_THAT_ANSWERS,
    });
    let admitted_in = machine.admits().apart_in().unwrap();
    let first_job_is = |active: &str, sub: &str, exec_main_code: u8| {
        let text = first_job_shown(admitted_in, active, sub, exec_main_code);
        std::fs::write(&shown, text).unwrap();
    };
    first_job_is("inactive", "dead", 0);
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &machine).with_policy(heavy_slots(1));
    let stalled = Request {
        slots: vec![String::from("heavy")],
        ..fixture.needing(10)
    };
    let (first, capture) = captured(|| jobs.launch(&stalled, "lane", at(0)).unwrap());
    assert_eq!(first.state, State::Launching);
    assert_eq!(capture.named("os.launch")[0]["ended"], "found_by_name");
    assert_eq!(machine.observe(&first.name), Observed::NotStarted);
    assert_eq!(machine.reserved(), Ok(Vec::new()));
    let ended = capture.named(jobs::RESERVATION_ENDED_EVENT);
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["event"], "loaded");
    assert_eq!(ended[0]["to"], "held_by_its_job");

    for second in [1, 31, 3600] {
        let refused = no_room(jobs.launch(&fixture.needing(10), "lane", at(second)));
        assert_eq!(refused.room.promised.len(), 1, "at {second}: {refused}");
        assert_eq!(refused.room.promised[0].held_back, 10 * GIB);
        let refused = no_room(jobs.launch(&fixture.taking(&["heavy"]), "lane", at(second)));
        assert_eq!(
            refused.room.slot("heavy").held_by,
            std::slice::from_ref(&first.name)
        );
    }

    first_job_is("active", "exited", 1);
    jobs.launch(&stalled, "lane", at(3601)).unwrap();
}

#[test]
fn a_queued_job_is_counted_at_its_commands_earlier_peak_as_it_was_admitted() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(20));
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let earlier = jobs.launch(&fixture.needing(1), "lane", at(-100)).unwrap();
    fixture.os.set(&earlier.name, peaked(8 * GIB, -50));
    jobs.observe(earlier.id, at(-50)).unwrap();
    let queued = jobs.launch(&fixture.needing(1), "lane", at(0)).unwrap();
    fixture.os.set(&queued.name, Observed::NotStarted);
    let room = jobs.room(at(3600)).unwrap();
    assert_eq!(room.promised.len(), 1);
    assert_eq!(room.promised[0].name, queued.name);
    assert_eq!(
        room.promised[0].expected.basis,
        Basis::EarlierRuns { peak: 8 * GIB }
    );
    assert_eq!(room.promised[0].held_back, 8 * GIB);
}

#[test]
fn a_second_heavy_job_waits_while_one_runs_and_starts_when_it_ends() {
    let fixture = Fixture::new();
    let mut other_store = fixture.other_store();
    let theirs = Jobs::new(&mut other_store, &fixture.os)
        .with_policy(heavy_slots(1))
        .launch(&fixture.taking(&["heavy"]), "other factory", at(0))
        .unwrap();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(heavy_slots(1));
    let refused = no_room(jobs.launch(&fixture.taking(&["heavy"]), "lane", at(1)));
    assert_eq!(
        refused.to_string(),
        format!(
            "no room: the slot heavy is full: 1 of 1 taken, by {}",
            theirs.name
        )
    );
    assert_eq!(fixture.count("SELECT count(*) FROM job"), 0);
    jobs.launch(&fixture.request(), "lane", at(1)).unwrap();
    fixture
        .os
        .set(&theirs.name, ended(How::Exited { code: 0 }, 2));
    let ours = jobs
        .launch(&fixture.taking(&["heavy"]), "lane", at(3))
        .unwrap();
    assert_eq!(ours.spec.slots, ["heavy"]);
    let started = fixture.os.starts();
    assert_eq!(started.last().unwrap().slots, ["heavy"]);
    let room = jobs.room(at(3)).unwrap();
    assert_eq!(room.slot("heavy").held_by, vec![ours.name]);
    assert_eq!(room.slot("heavy").capacity, Some(1));
}

#[test]
fn a_slot_with_no_capacity_set_admits_every_job() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(heavy_slots(1));
    for second in 0..3 {
        jobs.launch(&fixture.taking(&["gpu"]), "lane", at(second))
            .unwrap();
    }
    assert_eq!(jobs.room(at(3)).unwrap().slot("gpu").held_by.len(), 3);
    assert_eq!(jobs.room(at(3)).unwrap().slot("gpu").capacity, None);
}

#[test]
fn a_job_needing_memory_and_a_slot_waits_for_both() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(20));
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(heavy_slots(1));
    let both = Request {
        slots: vec![String::from("heavy")],
        ..fixture.needing(10)
    };
    let first = jobs.launch(&both, "lane", at(0)).unwrap();
    fixture.os.set_held(&first.name, gib(10));
    fixture.os.set_available(gib(5));
    let refused = no_room(jobs.launch(&both, "lane", at(1)));
    let said = refused.to_string();
    assert!(
        said.starts_with("no room: it needs 10.0 GiB free"),
        "{said}"
    );
    assert!(
        said.contains("; the slot heavy is full: 1 of 1 taken"),
        "{said}"
    );
}

#[test]
fn a_bad_slot_name_is_refused_before_anything_is_written() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let refused = jobs
        .launch(&fixture.taking(&["Heavy,gpu"]), "lane", at(0))
        .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "\"Heavy,gpu\" is not a slot name: use 1 to 40 of a-z, 0-9 and -, starting with a letter"
    );
    assert_eq!(fixture.count("SELECT count(*) FROM job"), 0);
}

#[test]
fn a_machine_that_cannot_list_its_jobs_admits_nothing_that_promises() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(20));
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.unreachable("jammed");
    let refused = no_room(jobs.launch(&fixture.taking(&["heavy"]), "lane", at(0)));
    assert_eq!(
        refused.to_string(),
        "the jobs running on this machine cannot be read: jammed"
    );
    fixture.os.reachable();
    jobs.launch(&fixture.taking(&["heavy"]), "lane", at(1))
        .unwrap();
}

#[test]
fn the_machine_file_sets_the_reserve_and_slot_capacities_over_the_factorys() {
    let fixture = Fixture::new();
    let machine_file = fixture.dir.path().join("machine.toml");
    std::fs::write(
        &machine_file,
        "memory_reserve = \"1G\"\n[slots]\nheavy = 1\n",
    )
    .unwrap();
    fixture.os.set_available(gib(5));
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(jobs::Policy {
        machine_file: Some(machine_file),
        ..jobs::Policy::default()
    });
    jobs.launch(&fixture.needing(4), "lane", at(0)).unwrap();
    jobs.launch(&fixture.taking(&["heavy"]), "lane", at(1))
        .unwrap();
    let refused = no_room(jobs.launch(&fixture.taking(&["heavy"]), "lane", at(2)));
    assert_eq!(refused.room.reserve, GIB);
    assert_eq!(refused.room.slot("heavy").capacity, Some(1));
}

#[test]
fn a_machines_number_for_a_slot_wins_over_the_factorys() {
    let fixture = Fixture::new();
    let machine_file = fixture.dir.path().join("machine.toml");
    std::fs::write(&machine_file, "[slots]\nheavy = 2\n").unwrap();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(jobs::Policy {
        machine_file: Some(machine_file),
        ..heavy_slots(1)
    });
    for second in 0..2 {
        jobs.launch(&fixture.taking(&["heavy"]), "lane", at(second))
            .unwrap();
    }
    let refused = no_room(jobs.launch(&fixture.taking(&["heavy"]), "lane", at(2)));
    assert_eq!(refused.room.slot("heavy").capacity, Some(2));
}

const HOUR: i64 = 3_600;

struct Limited {
    fixture: Fixture,
    machine_file: PathBuf,
}

impl Limited {
    fn to(lasting: &str) -> Limited {
        let fixture = Fixture::new();
        fixture.os.set_available(gib(20));
        let machine_file = fixture.dir.path().join("machine.toml");
        std::fs::write(&machine_file, lasting).unwrap();
        Limited {
            fixture,
            machine_file,
        }
    }

    fn set(&self, limit: &jobs::Limit, new: jobs::NewLimit, second: i64) {
        let by = ("owner", "a game");
        jobs::change_limit(&self.machine_file, limit, new, by, at(second)).unwrap();
    }

    fn heavy_for_a_while(&self, value: u64, second: i64, until: i64) {
        let until = at(until);
        self.set(&heavy(), jobs::NewLimit::ForAWhile { value, until }, second);
    }

    fn policy(&self) -> jobs::Policy {
        jobs::Policy {
            machine_file: Some(self.machine_file.clone()),
            ..jobs::Policy::default()
        }
    }

    fn capacity_at(&self, second: i64) -> Option<u32> {
        let mut store = self.fixture.store();
        let jobs = Jobs::new(&mut store, &self.fixture.os).with_policy(self.policy());
        jobs.room(at(second)).unwrap().slot("heavy").capacity
    }

    fn text(&self) -> String {
        std::fs::read_to_string(&self.machine_file).unwrap()
    }
}

fn heavy() -> jobs::Limit {
    jobs::Limit::Slot(String::from("heavy"))
}

const TWO_FIT: &str = "# builds\n[slots]\nheavy = 2 # two fit\n";

#[test]
fn a_slot_limit_of_one_for_two_hours_holds_back_the_second_job_until_the_time_is_over() {
    let limited = Limited::to(TWO_FIT);
    limited.heavy_for_a_while(1, 0, 2 * HOUR);
    let mut store = limited.fixture.store();
    let mut jobs = Jobs::new(&mut store, &limited.fixture.os).with_policy(limited.policy());
    let second = limited.fixture.taking(&["heavy"]);
    jobs.launch(&second, "lane", at(1)).unwrap();
    let refused = no_room(jobs.launch(&second, "lane", at(2 * HOUR - 1)));
    assert_eq!(refused.room.slot("heavy").capacity, Some(1));
    let ends = refused.room.ends_by_itself(&heavy()).unwrap();
    assert_eq!((ends.until, ends.then), (at(2 * HOUR), Some(2)));

    jobs.launch(&second, "lane", at(2 * HOUR)).unwrap();
    assert!(
        jobs.room(at(2 * HOUR))
            .unwrap()
            .end_by_themselves
            .is_empty()
    );
}

#[test]
fn a_limit_set_for_a_while_twice_returns_to_the_lasting_value() {
    let limited = Limited::to(TWO_FIT);
    limited.heavy_for_a_while(1, 0, HOUR);
    limited.heavy_for_a_while(0, 60, 3 * HOUR);
    assert_eq!(limited.capacity_at(2 * HOUR), Some(0));
    assert_eq!(limited.capacity_at(3 * HOUR), Some(2));
    limited.heavy_for_a_while(1, 4 * HOUR, 5 * HOUR);
    assert_eq!(limited.capacity_at(5 * HOUR), Some(2));
}

#[test]
fn a_limit_set_for_a_while_leaves_the_file_an_older_build_reads_and_is_over_after_days_without_a_command()
 {
    let limited = Limited::to(TWO_FIT);
    limited.heavy_for_a_while(1, 0, HOUR);
    assert_eq!(limited.text(), TWO_FIT);
    assert!(jobs::MachineLimits::parse(&limited.text()).is_ok());
    assert!(
        jobs::last_changes(&limited.machine_file)
            .unwrap()
            .is_empty()
    );
    assert_eq!(limited.capacity_at(1), Some(1));
    assert_eq!(limited.capacity_at(72 * HOUR), Some(2));
}

#[test]
fn a_plain_change_replaces_the_lasting_value_and_the_one_for_a_while() {
    for (new, holds) in [
        (jobs::NewLimit::Lasting(3), Some(3)),
        (jobs::NewLimit::Lasting(2), Some(2)),
        (jobs::NewLimit::Unset, None),
    ] {
        let limited = Limited::to(TWO_FIT);
        limited.heavy_for_a_while(1, 0, HOUR);
        limited.set(&heavy(), new, 60);
        for second in [61, 2 * HOUR] {
            assert_eq!(limited.capacity_at(second), holds, "{new:?}");
        }
    }
}

#[test]
fn the_log_names_who_replaced_a_limit_for_a_while_and_nobody_when_its_time_is_up() {
    let limited = Limited::to(TWO_FIT);
    let capture = Capture::default();
    test_log::captured_by(capture.clone(), || {
        for (new, set_at, second) in [
            (jobs::NewLimit::Lasting(2), 0, 60),
            (jobs::NewLimit::Unset, 61, 120),
            (jobs::NewLimit::Lasting(2), 121, 2 * HOUR),
        ] {
            limited.heavy_for_a_while(1, set_at, HOUR);
            let by = ("overseer-2", "builds wait");
            jobs::change_limit(&limited.machine_file, &heavy(), new, by, at(second)).unwrap();
        }
    });
    let logged: Vec<_> = capture
        .named(jobs::LIMIT_FOR_A_WHILE_EVENT)
        .into_iter()
        .map(|fields| {
            assert_eq!(fields["value"], "1");
            assert_eq!(fields["until"], at(HOUR).to_string());
            let said = |name: &str| fields.get(name).cloned().unwrap_or_default();
            [said("event"), said("by"), said("why")]
        })
        .collect();
    let set = ["set_for_a_while", "owner", "a game"];
    let replaced = ["replace_both", "overseer-2", "builds wait"];
    assert_eq!(
        logged,
        [set, replaced, set, replaced, set, ["time_is_up", "", ""]]
    );
}

#[test]
fn what_follows_a_limit_the_file_does_not_set_is_the_factorys_own() {
    let limited = Limited::to("");
    let reserve = jobs::Limit::MemoryReserve;
    let new = |value| jobs::NewLimit::ForAWhile {
        value,
        until: at(HOUR),
    };
    limited.set(&reserve, new(8 * GIB), 0);
    limited.heavy_for_a_while(1, 0, HOUR);
    let mut store = limited.fixture.store();
    let jobs = Jobs::new(&mut store, &limited.fixture.os).with_policy(jobs::Policy {
        memory_reserve: 3 * GIB,
        ..limited.policy()
    });
    let room = jobs.room(at(60)).unwrap();
    assert_eq!(room.reserve, 8 * GIB);
    assert_eq!(room.ends_by_itself(&reserve).unwrap().then, Some(3 * GIB));
    assert_eq!(room.ends_by_itself(&heavy()).unwrap().then, None);
    assert_eq!(jobs.room(at(HOUR)).unwrap().reserve, 3 * GIB);

    limited.set(&heavy(), jobs::NewLimit::Unset, 61);
    assert_eq!(limited.capacity_at(62), None);
}

#[test]
fn a_time_that_is_over_or_a_value_the_file_could_not_hold_changes_nothing() {
    let limited = Limited::to(TWO_FIT);
    let until = at(HOUR);
    for (limit, value, second) in [
        (heavy(), 1, HOUR),
        (heavy(), u64::from(u32::MAX) + 1, 0),
        (jobs::Limit::Slot(String::from("a,b")), 1, 0),
    ] {
        let new = jobs::NewLimit::ForAWhile { value, until };
        let by = ("owner", "");
        jobs::change_limit(&limited.machine_file, &limit, new, by, at(second)).unwrap_err();
        assert_eq!(limited.capacity_at(0), Some(2));
    }
}

#[test]
fn a_file_of_limits_for_a_while_that_cannot_be_read_is_named_with_what_it_holds() {
    let limited = Limited::to(TWO_FIT);
    let beside = limited.machine_file.with_extension("for-a-while.json");
    std::fs::write(&beside, "{").unwrap();
    let refused = jobs::MachineLimits::read(&limited.machine_file, at(0))
        .unwrap_err()
        .to_string();
    assert!(
        refused.starts_with(&format!("{}: ", beside.display()))
            && refused.ends_with("as JSON; fix it or remove it"),
        "{refused}"
    );
}

#[test]
fn only_a_merge_check_is_launched_with_a_weight_and_the_machine_file_sets_it_or_turns_it_off() {
    for (written, weight) in [
        ("", Some(400)),
        ("merge_check_cpu_weight = 250\n", Some(250)),
        ("merge_check_cpu_weight = 0\n", None),
    ] {
        let fixture = Fixture::new();
        let machine_file = fixture.dir.path().join("machine.toml");
        std::fs::write(&machine_file, written).unwrap();
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(jobs::Policy {
            machine_file: Some(machine_file),
            ..jobs::Policy::default()
        });
        let merge_check = Request {
            merge_check: true,
            ..fixture.request()
        };
        let merges = jobs.launch(&merge_check, "lander", at(0)).unwrap();
        let other = jobs.launch(&fixture.request(), "lane", at(1)).unwrap();
        let started: Vec<Option<u32>> = fixture
            .os
            .starts()
            .iter()
            .map(|spec| spec.cpu_weight)
            .collect();
        assert_eq!(started, [weight, None], "{written:?}");
        assert_eq!(
            [merges.spec.cpu_weight, other.spec.cpu_weight],
            [weight, None],
            "{written:?}"
        );
    }
}

#[test]
fn a_job_that_gives_way_weighs_less_than_others_and_a_merge_check_keeps_its_own_weight() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(jobs::Policy {
        cpu_weight: Some(jobs::CPU_WEIGHT_THAT_GIVES_WAY),
        ..jobs::Policy::default()
    });
    let merge_check = Request {
        merge_check: true,
        ..fixture.request()
    };
    let gives_way = jobs.launch(&fixture.request(), "own_build", at(0)).unwrap();
    let merges = jobs.launch(&merge_check, "lander", at(1)).unwrap();
    assert_eq!(gives_way.spec.cpu_weight, Some(20));
    assert_eq!(merges.spec.cpu_weight, Some(400));
}

#[test]
fn a_bad_machine_file_refuses_only_jobs_that_need_admission() {
    let fixture = Fixture::new();
    let machine_file = fixture.dir.path().join("machine.toml");
    std::fs::write(&machine_file, "[slot]\nheavy = 1\n").unwrap();
    fixture.os.set_available(gib(20));
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(jobs::Policy {
        machine_file: Some(machine_file.clone()),
        ..jobs::Policy::default()
    });
    jobs.launch(&fixture.request(), "lane", at(0)).unwrap();
    let refused = jobs
        .launch(&fixture.taking(&["heavy"]), "lane", at(1))
        .unwrap_err();
    assert!(matches!(refused, Error::BadMachineFile(_)), "{refused:?}");
    assert!(
        refused
            .to_string()
            .starts_with(&format!("{}: ", machine_file.display())),
        "{refused}"
    );
    assert!(
        refused.to_string().ends_with("fix it or remove it"),
        "{refused}"
    );
}

#[test]
fn a_slot_with_a_capacity_of_zero_says_so() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os).with_policy(heavy_slots(0));
    let refused = no_room(jobs.launch(&fixture.taking(&["heavy"]), "lane", at(0)));
    assert_eq!(
        refused.to_string(),
        "no room: the slot heavy has a capacity of 0 on this machine, so it admits nothing"
    );
}

enum Stuck {
    StillLoaded,
    NoAnswer,
}

struct OneWontUnload {
    os: Scripted,
    stuck: JobName,
    how: Stuck,
}

impl Os for OneWontUnload {
    fn runner_name(&self) -> &'static str {
        self.os.runner_name()
    }

    fn job_of_process(&self, pid: u32) -> Option<JobName> {
        self.os.job_of_process(pid)
    }

    fn admits(&self) -> &os::Admits {
        self.os.admits()
    }

    fn memory_total(&self) -> Memory {
        self.os.memory_total()
    }

    fn environment(&self) -> Result<std::collections::BTreeMap<String, String>, Unreachable> {
        self.os.environment()
    }

    fn start(&self, spec: &JobSpec) -> Result<(), StartError> {
        self.os.start(spec)
    }

    fn observe(&self, name: &JobName) -> Observed {
        self.os.observe(name)
    }

    fn stop(&self, name: &JobName) -> Result<(), Unreachable> {
        self.os.stop(name)
    }

    fn forget(&self, name: &JobName, stop_timeout: Option<Duration>) -> Result<(), ForgetError> {
        if *name == self.stuck {
            return Err(match self.how {
                Stuck::StillLoaded => ForgetError::Failed {
                    runner: os::SERVICE_MANAGER,
                    why: format!("{name} stopped but was still loaded"),
                },
                Stuck::NoAnswer => ForgetError::NoAnswer {
                    runner: os::SERVICE_MANAGER,
                    why: format!("systemctl stop {name} gave no answer"),
                },
            });
        }
        self.os.forget(name, stop_timeout)
    }

    fn names(&self, prefix: &str) -> Result<Vec<JobName>, Unreachable> {
        self.os.names(prefix)
    }

    fn memory_available(&self) -> Memory {
        self.os.memory_available()
    }

    fn cores(&self) -> Cores {
        self.os.cores()
    }

    fn memory_held(&self, name: &JobName) -> Memory {
        self.os.memory_held(name)
    }

    fn cpu_used(&self, name: &JobName) -> Result<Option<Duration>, Unreachable> {
        self.os.cpu_used(name)
    }

    fn asleep(&self, name: &JobName) -> Option<Duration> {
        self.os.asleep(name)
    }

    fn waits_for_folder(&self, name: &JobName) -> Result<Option<os::HeldFolder>, String> {
        self.os.waits_for_folder(name)
    }

    fn held_peak(&self, name: &JobName) -> Option<HeldPeak> {
        self.os.held_peak(name)
    }

    fn keep_held_peak(&self, name: &JobName, peak: Option<HeldPeak>) -> Result<(), Unreachable> {
        self.os.keep_held_peak(name, peak)
    }

    fn promised(&self) -> Result<Vec<Promised>, Unreachable> {
        self.os.promised()
    }

    fn reserved(&self) -> Result<Vec<Reserved>, Unreachable> {
        self.os.reserved()
    }

    fn line(&self) -> Result<Vec<InLine>, Unreachable> {
        self.os.line()
    }

    fn admission(&self) -> Result<Admission, NotAdmitted> {
        self.os.admission()
    }
}

#[test]
fn sweep_goes_on_past_a_service_that_will_not_unload() {
    let fixture = Fixture::new();
    let stuck = JobName::new(format!("{PREFIX}98")).unwrap();
    let orphan = JobName::new(format!("{PREFIX}99")).unwrap();
    let os = OneWontUnload {
        os: Scripted::new(),
        stuck: stuck.clone(),
        how: Stuck::StillLoaded,
    };
    os.os.set(
        &stuck,
        Observed::Running {
            pid: 6,
            memory_in_use: None,
        },
    );
    os.os.set(
        &orphan,
        Observed::Running {
            pid: 7,
            memory_in_use: None,
        },
    );
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &os);
    assert_eq!(jobs.sweep().unwrap(), vec![orphan]);
    assert_eq!(
        os.os.observe(&stuck),
        Observed::Running {
            pid: 6,
            memory_in_use: None
        }
    );
    assert_eq!(os.os.names(PREFIX).unwrap(), vec![stuck]);
}

#[test]
fn a_sweep_asks_a_manager_that_gave_no_answer_nothing_more() {
    let fixture = Fixture::new();
    let first = JobName::new(format!("{PREFIX}97")).unwrap();
    let stuck = JobName::new(format!("{PREFIX}98")).unwrap();
    let after = JobName::new(format!("{PREFIX}99")).unwrap();
    let os = OneWontUnload {
        os: Scripted::new(),
        stuck: stuck.clone(),
        how: Stuck::NoAnswer,
    };
    for (pid, name) in [(1, &first), (2, &stuck), (3, &after)] {
        os.os.set(
            name,
            Observed::Running {
                pid,
                memory_in_use: None,
            },
        );
    }
    let capture = Capture::default();
    let swept = test_log::captured_by(capture.clone(), || {
        let mut store = fixture.store();
        Jobs::new(&mut store, &os).sweep().unwrap()
    });
    assert_eq!(swept, vec![first.clone()]);
    assert_eq!(os.os.forgets(), vec![first]);
    assert_eq!(
        os.os.observe(&after),
        Observed::Running {
            pid: 3,
            memory_in_use: None
        }
    );
    let gave_up = capture.named("job.sweep_gave_up");
    assert_eq!(gave_up.len(), 1);
    assert_eq!(gave_up[0]["name"], stuck.as_str());
    assert_eq!(gave_up[0]["not_looked_at"], "1");
}

#[test]
fn forget_is_given_the_jobs_own_stop_timeout_and_an_orphan_none() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let request = Request {
        stop_timeout: Duration::from_secs(25),
        ..fixture.request()
    };
    let done = jobs.launch(&request, "owner", at(0)).unwrap();
    fixture
        .os
        .set(&done.name, ended(How::Exited { code: 0 }, 1));
    jobs.observe(done.id, at(1)).unwrap();
    fixture
        .os
        .set(&done.name, ended(How::Exited { code: 0 }, 1));
    let orphan = JobName::new(format!("{PREFIX}99")).unwrap();
    fixture.os.set(
        &orphan,
        Observed::Running {
            pid: 6,
            memory_in_use: None,
        },
    );
    jobs.sweep().unwrap();
    let forgets: Vec<Call> = fixture
        .os
        .calls()
        .into_iter()
        .filter(|call| matches!(call, Call::Forget(..)))
        .collect();
    let waited = Some(Duration::from_secs(25));
    assert_eq!(
        forgets,
        vec![
            Call::Forget(done.name.clone(), waited),
            Call::Forget(done.name, waited),
            Call::Forget(orphan, None),
        ]
    );
}

fn rows_following_for(reads: i64) -> (usize, Capture, Fixture) {
    let fixture = Fixture::new();
    let ((), capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        for read in 0..reads {
            let memory_in_use = u64::try_from(read % 600).unwrap() * MIB;
            fixture.os.set(
                &job.name,
                Observed::Running {
                    pid: 42,
                    memory_in_use: Some(InUse {
                        with_files: memory_in_use,
                        held: Some(memory_in_use),
                    }),
                },
            );
            jobs.observe(job.id, at(read / 2)).unwrap();
        }
        fixture
            .os
            .set(&job.name, ended(How::Exited { code: 0 }, reads));
        assert!(jobs.observe(job.id, at(reads)).unwrap().state.is_final());
        jobs.observe(job.id, at(reads + 1)).unwrap();
    });
    let rows = capture.0.lock().unwrap().len();
    (rows, capture, fixture)
}

#[test]
fn a_job_followed_for_hours_writes_as_many_rows_as_one_followed_for_seconds() {
    let (briefly, _, _) = rows_following_for(10);
    let (for_hours, capture, _) = rows_following_for(4 * 60 * 60 * 2);
    assert_eq!(for_hours, briefly, "{:?}", capture.0.lock().unwrap());
    assert_eq!(capture.named(SEEN_EVENT).len(), 2);
    let followed = capture.named(FOLLOWED_EVENT);
    assert_eq!(followed.len(), 1, "{followed:?}");
    assert_eq!(followed[0]["reads"], (4 * 60 * 60 * 2 + 1).to_string());
    assert!(followed[0].contains_key("slowest_ms"), "{followed:?}");
    assert_eq!(followed[0]["state"], "exited");
}

#[test]
fn a_followed_job_keeps_the_most_memory_it_used_in_each_minute() {
    let (_, _, fixture) = rows_following_for(4 * 60 * 2);
    assert_eq!(
        fixture.count("SELECT count(*) FROM job_memory WHERE job = 1"),
        4
    );
    let first_minute = memory_minute(at(0));
    let kept = |minute: i64| {
        fixture.count(&format!(
            "SELECT most FROM job_memory WHERE job = 1 AND minute = {}",
            first_minute + minute
        ))
    };
    assert_eq!(kept(0), i64::try_from(119 * MIB).unwrap());
    assert_eq!(kept(1), i64::try_from(239 * MIB).unwrap());
    assert_eq!(kept(3), i64::try_from(479 * MIB).unwrap());
}

#[test]
fn a_command_waiting_for_room_all_night_writes_rows_by_the_ten_minutes_never_by_the_ask() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(5));
    let night = 8 * 60 * 60 / 15;
    let (_, capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let mut wait = WaitForRoom::new();
        for poll in 0..night {
            no_room(jobs.launch_or_wait(&fixture.needing(6), "owner", &mut wait, at(poll * 15)));
        }
        fixture.os.set_available(gib(20));
        jobs.launch_or_wait(&fixture.needing(6), "owner", &mut wait, at(night * 15))
            .unwrap();
        assert_eq!(wait.reads().count, u64::try_from(night + 1).unwrap());
    });
    let rows = capture.0.lock().unwrap().len();
    let ten_minutes = 8 * 6;
    assert!(rows <= ten_minutes + 4, "{rows} rows for {night} asks");
    let found = capture.named(FOUND_ROOM_EVENT);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["reads"], (night + 1).to_string());
    assert!(found[0].contains_key("slowest_ms"), "{found:?}");
}

fn running_using(mib: Option<u64>) -> Observed {
    Observed::Running {
        pid: 42,
        memory_in_use: mib.map(|mib| InUse {
            with_files: mib * MIB,
            held: Some(mib * MIB),
        }),
    }
}

#[test]
fn a_minute_keeps_its_most_through_a_fall_and_a_read_with_no_memory() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    for (second, mib) in [(1, Some(100)), (2, Some(300)), (3, Some(200)), (4, None)] {
        fixture.os.set(&job.name, running_using(mib));
        jobs.observe(job.id, at(second)).unwrap();
    }
    fixture.os.set(&job.name, running_using(Some(50)));
    jobs.observe(job.id, at(61)).unwrap();
    fixture
        .os
        .set(&job.name, ended(How::Exited { code: 0 }, 62));
    jobs.observe(job.id, at(62)).unwrap();
    let first_minute = memory_minute(at(0));
    let kept = |minute: i64| {
        fixture.count(&format!(
            "SELECT most FROM job_memory WHERE job = 1 AND minute = {}",
            first_minute + minute
        ))
    };
    assert_eq!(kept(0), i64::try_from(300 * MIB).unwrap());
    assert_eq!(kept(1), i64::try_from(50 * MIB).unwrap());
}

#[test]
fn a_second_follower_that_sees_the_same_answer_logs_nothing_new() {
    let fixture = Fixture::new();
    let ((), capture) = captured(|| {
        let mut store = fixture.store();
        let job = Jobs::new(&mut store, &fixture.os)
            .launch(&fixture.request(), "owner", at(0))
            .unwrap();
        fixture.os.set(&job.name, running_using(Some(1)));
        Jobs::new(&mut store, &fixture.os)
            .observe(job.id, at(1))
            .unwrap();
        let mut other = fixture.store();
        Jobs::new(&mut other, &fixture.os)
            .observe(job.id, at(2))
            .unwrap();
    });
    assert_eq!(capture.named(SEEN_EVENT).len(), 1);
}

#[test]
fn a_job_that_ends_where_its_follower_cannot_see_is_summed_up_once_its_following_lapses() {
    let fixture = Fixture::new();
    let ((), capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let left = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        let kept = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        fixture.os.set(&left.name, running_using(Some(1)));
        fixture.os.set(&kept.name, running_using(Some(1)));
        for second in 1..=3 {
            jobs.observe(left.id, at(second)).unwrap();
        }
        rusqlite::Connection::open(fixture.path())
            .unwrap()
            .execute(
                "UPDATE job SET state = 'lost', ended_at = ?1 WHERE id = ?2",
                rusqlite::params![at(4).as_millisecond(), left.id.0],
            )
            .unwrap();
        let lapses = FOLLOWING_LAPSES.as_secs();
        for second in 1..=lapses + 4 {
            jobs.observe(kept.id, at(second)).unwrap();
        }
    });
    let followed = capture.named(FOLLOWED_EVENT);
    assert_eq!(followed.len(), 1, "{followed:?}");
    assert_eq!(followed[0]["id"], "1");
    assert_eq!(followed[0]["reads"], "3");
    assert_eq!(followed[0]["state"], "lost");
}

#[test]
fn a_follower_that_stops_before_its_job_ends_sums_up_what_it_read() {
    let fixture = Fixture::new();
    let ((), capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        fixture.os.set(&job.name, running_using(Some(1)));
        for second in 1..=5 {
            jobs.observe(job.id, at(second)).unwrap();
        }
        jobs.stop_following(job.id);
        jobs.stop_following(job.id);
    });
    let followed = capture.named(FOLLOWED_EVENT);
    assert_eq!(followed.len(), 1, "{followed:?}");
    assert_eq!(followed[0]["reads"], "5");
}

#[test]
fn a_follower_that_pauses_past_the_lapse_and_reads_on_sums_its_job_up_once() {
    let fixture = Fixture::new();
    let ((), capture) = captured(|| {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let first = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        let second = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        fixture.os.set(&first.name, running_using(Some(1)));
        fixture.os.set(&second.name, running_using(Some(1)));
        let resumed = FOLLOWING_LAPSES.as_secs() * 3;
        for second_at in [1, 2, resumed, resumed + 1] {
            jobs.observe(second.id, at(second_at)).unwrap();
            jobs.observe(first.id, at(second_at)).unwrap();
        }
        fixture
            .os
            .set(&first.name, ended(How::Exited { code: 0 }, resumed + 2));
        jobs.observe(first.id, at(resumed + 2)).unwrap();
    });
    let followed = capture.named(FOLLOWED_EVENT);
    assert_eq!(followed.len(), 1, "{followed:?}");
    assert_eq!(followed[0]["id"], "1");
    assert_eq!(followed[0]["reads"], "5");
}

#[test]
fn a_job_waits_below_the_lower_disk_floor_and_starts_at_it() {
    for (size, floor) in [(50_u64, 5 * GIB / 2), (900, 10 * GIB)] {
        let fixture = Fixture::new();
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let mut wait = WaitForRoom::new();
        let request = fixture.needing(2);
        fixture.os.set_available(gib(20));
        let total = size * GIB;
        fixture.os.set_disk(Ok(os::Disk {
            free: floor - 1,
            total,
        }));
        let refused = no_room(jobs.launch_or_wait(&request, "lane", &mut wait, at(0)));
        assert!(
            !refused.room.admits(refused.expected.as_ref().unwrap()),
            "the room must agree with the refusal even when memory is plentiful"
        );
        assert_eq!(refused.lacks().to_string(), "disk space");
        assert!(
            refused.to_string().contains(&bytes_in_words(floor)),
            "give the free space needed: {refused}"
        );
        assert_eq!(fixture.count("SELECT count(*) FROM job"), 0);
        assert!(fixture.os.starts().is_empty());
        fixture.os.set_disk(Ok(os::Disk { free: floor, total }));
        jobs.launch_or_wait(&request, "lane", &mut wait, at(1))
            .unwrap();
        assert_eq!(fixture.os.starts().len(), 1);
    }
}

#[test]
fn an_unreadable_disk_is_reported_without_refusing_a_job() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    fixture.os.set_disk(Err(String::from("unreadable")));
    fixture.os.set_available(gib(20));
    assert!(
        jobs.room(at(0))
            .unwrap()
            .disk
            .to_string()
            .contains("unknown (unreadable)")
    );
    jobs.launch(&fixture.needing(2), "lane", at(0)).unwrap();
}

#[test]
fn the_disk_floor_never_asks_for_a_rounded_size_already_free() {
    let total = 63_u64 << 30;
    let disk = jobs::DiskSpace::from(os::Disk {
        total,
        free: total.div_ceil(20) - 1,
    });
    let text = disk.to_string();
    assert!(
        text.contains("3.1 GiB free") && text.contains("at least 5% (about 3.1 GiB)"),
        "give the percentage when rounding hides the shortage: {text}"
    );
}

fn held(folder: &str, pid: u32, job: Option<&JobName>) -> os::HeldFolder {
    os::HeldFolder {
        folder: PathBuf::from(folder),
        holder: Some(os::FolderHolder {
            pid,
            job: job.cloned(),
        }),
    }
}

fn runs(jobs: &mut Jobs<'_>, fixture: &Fixture, second: i64) -> Job {
    let job = jobs
        .launch(&fixture.request(), "owner", at(second))
        .unwrap();
    fixture.os.set(
        &job.name,
        Observed::Running {
            pid: 42,
            memory_in_use: None,
        },
    );
    jobs.observe(job.id, at(second)).unwrap()
}

#[test]
fn a_wait_for_a_build_folder_is_kept_with_its_holder_and_is_no_part_of_a_runs_length() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let builds = runs(&mut jobs, &fixture, 0);
    let other_factorys = JobName::new("wf-0ther-7").unwrap();
    let waits = runs(&mut jobs, &fixture, 0);
    let looks = |jobs: &mut Jobs<'_>, seen, second| {
        fixture.os.set_waits_for_folder(&waits.name, seen);
        jobs.observe(waits.id, at(second)).unwrap();
        jobs.folder_wait(waits.id).unwrap()
    };

    let first = looks(
        &mut jobs,
        Ok(Some(held("/t/debug", 5, Some(&builds.name)))),
        10,
    )
    .unwrap();
    assert_eq!(
        first,
        jobs::FolderWait {
            job: waits.id,
            folder: PathBuf::from("/t/debug"),
            held_by: format!("job {} (`make check`)", builds.id),
            holder: Some(builds.id),
            since: at(10),
        }
    );
    let unnamed = os::HeldFolder {
        folder: PathBuf::from("/t/debug"),
        holder: None,
    };
    assert_eq!(looks(&mut jobs, Ok(Some(unnamed)), 20), Some(first.clone()));
    let other_writer = rusqlite::Connection::open(fixture.path()).unwrap();
    other_writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let same = Ok(Some(held("/t/debug", 5, Some(&builds.name))));
    assert_eq!(
        looks(&mut jobs, same, 25),
        Some(first.clone()),
        "a look that sees nothing new writes nothing, so it waits for no writer"
    );
    drop(other_writer);
    assert_eq!(
        looks(&mut jobs, Err(String::from("no /proc/locks")), 30),
        Some(first.clone()),
        "a look that could not read the locks ends no wait"
    );
    let handed = looks(
        &mut jobs,
        Ok(Some(held("/t/debug", 6, Some(&other_factorys)))),
        40,
    )
    .unwrap();
    assert_eq!(
        handed.held_by,
        "wf-0ther-7, which this factory did not start"
    );
    assert_eq!((handed.holder, handed.since), (None, at(10)));
    assert_eq!(jobs.folder_waits().unwrap(), [handed]);
    assert_eq!(
        jobs.waited_for_folders(waits.id, at(50)).unwrap(),
        SignedDuration::from_secs(40),
        "a wait still open counts up to now"
    );
    assert_eq!(looks(&mut jobs, Ok(None), 60), None);
    let again = looks(&mut jobs, Ok(Some(held("/t/release", 7, None))), 70).unwrap();
    assert_eq!(again.held_by, "process 7, outside any job wf started");
    fixture
        .os
        .set(&waits.name, ended(How::Exited { code: 0 }, 100));
    assert!(jobs.observe(waits.id, at(101)).unwrap().state.is_final());
    assert_eq!(jobs.folder_waits().unwrap(), [], "a wait ends with its job");
    assert_eq!(
        jobs.waited_for_folders(waits.id, at(500)).unwrap(),
        SignedDuration::from_secs(50 + 30)
    );

    let next = runs(&mut jobs, &fixture, 200);
    assert_eq!(
        jobs.lengths_of_good_runs_before(&next).unwrap(),
        [SignedDuration::from_secs(20)],
        "100 seconds from launch to end, 80 of them spent waiting"
    );
    let moves: Vec<(String, String, String)> = jobs
        .store()
        .transitions("folder_wait", waits.id.0)
        .unwrap()
        .into_iter()
        .map(|row| (row.from, row.event, row.to))
        .collect();
    let moved = |from: &str, event: &str, to: &str| (from.into(), event.into(), to.into());
    assert_eq!(
        moves,
        [
            moved("not_waiting", "block", "waiting"),
            moved("waiting", "hand_over", "waiting"),
            moved("waiting", "unblock", "not_waiting"),
            moved("not_waiting", "block", "waiting"),
            moved("waiting", "unblock", "not_waiting"),
        ]
    );
}

#[test]
fn a_job_that_goes_from_one_held_folder_to_another_waits_for_the_second_from_then_on() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = runs(&mut jobs, &fixture, 0);
    for (folder, second) in [("/t/debug", 10), ("/t/release", 25)] {
        fixture
            .os
            .set_waits_for_folder(&job.name, Ok(Some(held(folder, 5, None))));
        jobs.observe(job.id, at(second)).unwrap();
        let wait = jobs.folder_wait(job.id).unwrap().unwrap();
        assert_eq!(
            (wait.folder, wait.since),
            (PathBuf::from(folder), at(second))
        );
    }
    assert_eq!(
        jobs.waited_for_folders(job.id, at(30)).unwrap(),
        SignedDuration::from_secs(20)
    );
}

#[test]
fn a_command_is_shown_in_brief_without_its_later_lines() {
    let brief = |words: &[&str]| {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        jobs::command_in_brief(&words)
    };
    assert_eq!(brief(&["cargo", "test"]), "cargo test");
    assert_eq!(
        brief(&["claude", "-p", "Read this\nand that"]),
        "claude -p Read this..."
    );
    assert_eq!(
        brief(&["x".repeat(200).as_str()]),
        format!("{}...", "x".repeat(80))
    );
}

struct Factory<'f> {
    store: Store,
    os: &'f dyn Os,
    policy: jobs::Policy,
}

impl Factory<'_> {
    fn asks(
        &mut self,
        request: &Request,
        wait: &mut WaitForRoom<'_>,
        second: i64,
    ) -> Result<Job, Error> {
        Jobs::new(&mut self.store, self.os)
            .with_policy(self.policy.clone())
            .launch_or_wait(request, "lane", wait, at(second))
    }

    fn launches(&mut self, request: &Request, second: i64) -> Result<Job, Error> {
        Jobs::new(&mut self.store, self.os)
            .with_policy(self.policy.clone())
            .launch(request, "lane", at(second))
    }

    fn room(&mut self, second: i64) -> Room {
        Jobs::new(&mut self.store, self.os)
            .with_policy(self.policy.clone())
            .room(at(second))
            .unwrap()
    }
}

fn limits(slots: &[(&str, u32)]) -> jobs::Policy {
    jobs::Policy {
        slots: slots
            .iter()
            .map(|(slot, capacity)| ((*slot).to_owned(), *capacity))
            .collect(),
        ..jobs::Policy::default()
    }
}

impl Fixture {
    fn factory(&self, slots: &[(&str, u32)]) -> Factory<'_> {
        Factory {
            store: self.store(),
            os: &self.os,
            policy: limits(slots),
        }
    }

    fn other_factory(&self, slots: &[(&str, u32)]) -> Factory<'_> {
        Factory {
            store: self.other_store(),
            os: &self.os,
            policy: limits(slots),
        }
    }

    fn ends(&self, job: &Job, second: i64) {
        self.os
            .set(&job.name, ended(How::Exited { code: 0 }, second));
    }
}

#[test]
fn three_commands_run_in_the_order_they_asked_though_the_first_asks_least_often_and_is_another_factorys()
 {
    let fixture = Fixture::new();
    let mut ours = fixture.factory(&[("heavy", 1)]);
    let mut theirs = fixture.other_factory(&[("heavy", 1)]);
    let heavy = fixture.taking(&["heavy"]);
    let holder = ours.launches(&heavy, 0).unwrap();
    let every = [60, 7, 3];
    let mut waits = [WaitForRoom::new(), WaitForRoom::new(), WaitForRoom::new()];
    let mut ran: Vec<usize> = Vec::new();
    let mut running: Option<(Job, i64)> = Some((holder, 70));
    for second in 1..400 {
        if let Some((job, ends_at)) = &running
            && *ends_at == second
        {
            fixture.ends(job, second);
            running = None;
        }
        for (asker, wait) in waits.iter_mut().enumerate() {
            let first_ask = i64::try_from(asker).unwrap() + 1;
            if ran.contains(&asker)
                || second < first_ask
                || (second - first_ask) % every[asker] != 0
            {
                continue;
            }
            let factory = if asker == 0 { &mut theirs } else { &mut ours };
            if let Ok(job) = factory.asks(&heavy, wait, second) {
                assert!(running.is_none(), "two at once at {second}");
                running = Some((job, second + 30));
                ran.push(asker);
            }
        }
    }
    assert_eq!(ran, [0, 1, 2]);
    assert!(ours.room(400).line.is_empty());
}

#[test]
fn a_command_that_does_not_wait_does_not_pass_those_in_line_and_is_told_who_goes_first() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[("heavy", 1)]);
    let heavy = fixture.taking(&["heavy"]);
    let holder = factory.launches(&heavy, 0).unwrap();
    let mut wait = WaitForRoom::new();
    no_room(factory.asks(&heavy, &mut wait, 1));
    let behind = no_room(factory.launches(&heavy, 2));
    assert!(
        behind
            .to_string()
            .ends_with(", and 1 command is ahead in line for it"),
        "{behind}"
    );
    fixture.ends(&holder, 3);
    let refused = no_room(factory.launches(&heavy, 4));
    let first = refused.room.line[0].wait.clone();
    assert_eq!(
        refused.to_string(),
        format!(
            "no room: the slot heavy has a place, which goes first to what is ahead in line for it: {first}"
        )
    );
    assert_eq!(refused.lacks().to_string(), "the slot heavy");
    factory.asks(&heavy, &mut wait, 5).unwrap();
}

#[test]
fn a_command_that_stopped_asking_holds_the_place_no_longer_than_stated_and_keeps_its_order_if_it_returns()
 {
    let fixture = Fixture::new();
    let lasts = PLACE_LASTS_UNHEARD.as_secs();
    let ((), capture) = captured(|| {
        let mut factory = fixture.factory(&[("heavy", 1)]);
        let heavy = fixture.taking(&["heavy"]);
        let holder = factory.launches(&heavy, 0).unwrap();
        let (mut silent, mut second, mut third) =
            (WaitForRoom::new(), WaitForRoom::new(), WaitForRoom::new());
        no_room(factory.asks(&heavy, &mut silent, 1));
        no_room(factory.asks(&heavy, &mut second, 2));
        fixture.ends(&holder, 3);
        no_room(factory.asks(&heavy, &mut second, 1 + lasts));
        let job = factory.asks(&heavy, &mut second, 2 + lasts).unwrap();
        no_room(factory.asks(&heavy, &mut third, 3 + lasts));
        no_room(factory.asks(&heavy, &mut silent, 4 + lasts));
        fixture.ends(&job, 5 + lasts);
        no_room(factory.asks(&heavy, &mut third, 6 + lasts));
        factory.asks(&heavy, &mut silent, 7 + lasts).unwrap();
    });
    let moves = capture.named(PLACE_IN_LINE_EVENT);
    let events: Vec<&str> = moves.iter().map(|moved| moved["event"].as_str()).collect();
    assert_eq!(events, ["stopped_asking", "admitted", "admitted", "left"]);
}

#[test]
fn a_command_that_lacks_memory_or_another_slot_keeps_no_free_place_from_the_one_behind_it() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(8));
    let mut factory = fixture.factory(&[("heavy", 1), ("gpu", 1)]);
    let heavy = fixture.taking(&["heavy"]);
    let holder = factory.launches(&heavy, 0).unwrap();
    let gpu = factory.launches(&fixture.taking(&["gpu"]), 0).unwrap();
    let (mut lacks_memory, mut lacks_the_gpu) = (WaitForRoom::new(), WaitForRoom::new());
    let large = Request {
        slots: heavy.slots.clone(),
        ..fixture.needing(10)
    };
    let both = fixture.taking(&["heavy", "gpu"]);
    no_room(factory.asks(&large, &mut lacks_memory, 1));
    no_room(factory.asks(&both, &mut lacks_the_gpu, 2));
    fixture.ends(&holder, 3);
    let behind = factory.launches(&heavy, 4).unwrap();
    fixture.ends(&behind, 5);
    fixture.ends(&gpu, 5);
    no_room(factory.launches(&heavy, 6));
    let both = factory.asks(&both, &mut lacks_the_gpu, 7).unwrap();
    fixture.ends(&both, 8);
    fixture.os.set_available(gib(20));
    no_room(factory.launches(&heavy, 9));
    factory.asks(&large, &mut lacks_memory, 10).unwrap();
}

#[test]
fn a_command_ahead_with_a_larger_reserve_of_its_own_is_judged_by_that_reserve() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(8));
    let mut careful = fixture.other_factory(&[("heavy", 1)]);
    careful.policy.memory_reserve = 7 * GIB;
    let mut factory = fixture.factory(&[("heavy", 1)]);
    let heavy = Request {
        slots: vec![String::from("heavy")],
        ..fixture.needing(2)
    };
    let mut wait = WaitForRoom::new();
    no_room(careful.asks(&heavy, &mut wait, 0));
    factory.launches(&heavy, 1).unwrap();
}

#[test]
fn memory_the_first_in_line_needs_is_not_taken_by_one_behind_it_for_the_same_slot_only() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(13));
    let mut factory = fixture.factory(&[("heavy", 2)]);
    let sized = |gib| Request {
        slots: vec![String::from("heavy")],
        ..fixture.needing(gib)
    };
    let holders = [0, 0].map(|second| {
        factory
            .launches(&fixture.taking(&["heavy"]), second)
            .unwrap()
    });
    let mut first = WaitForRoom::new();
    no_room(factory.asks(&sized(8), &mut first, 1));
    for holder in &holders {
        fixture.ends(holder, 2);
    }
    no_room(factory.launches(&sized(4), 3));
    factory.launches(&sized(2), 4).unwrap();
    factory.asks(&sized(8), &mut first, 5).unwrap();
}

#[test]
fn a_merge_check_goes_before_the_checks_that_asked_earlier_for_its_slot() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[("heavy", 1)]);
    let lanes = fixture.taking(&["heavy"]);
    let merge = Request {
        merge_check: true,
        ..lanes.clone()
    };
    let holder = factory.launches(&lanes, 0).unwrap();
    let (mut lane, mut lander) = (WaitForRoom::new(), WaitForRoom::new());
    no_room(factory.asks(&lanes, &mut lane, 1));
    no_room(factory.asks(&merge, &mut lander, 2));
    fixture.ends(&holder, 3);
    no_room(factory.asks(&lanes, &mut lane, 4));
    let merging = factory.asks(&merge, &mut lander, 5).unwrap();
    fixture.ends(&merging, 6);
    factory.asks(&lanes, &mut lane, 7).unwrap();
}

fn merge_check_needing(fixture: &Fixture, gib: u64) -> Request {
    Request {
        merge_check: true,
        command: vec![String::from("merge-check")],
        ..fixture.needing(gib)
    }
}

struct SmallJobs<'f> {
    fixture: &'f Fixture,
    declare_their_need: bool,
    running: Vec<(Job, i64)>,
    started: usize,
}

impl SmallJobs<'_> {
    const MACHINE: u64 = 20;
    const EACH: u64 = 2;
    const RUN_FOR: i64 = 30;
    const KEPT_BACK: u64 = 3;

    fn leaves(&self) -> u64 {
        let in_use = Self::EACH * u64::try_from(self.running.len()).unwrap();
        Self::MACHINE - Self::KEPT_BACK - in_use
    }

    fn show_what_is_available(&self) {
        self.fixture
            .os
            .set_available(gib(self.leaves() + Self::KEPT_BACK));
    }

    fn end_those_due(&mut self, second: i64) {
        let (over, running) = std::mem::take(&mut self.running)
            .into_iter()
            .partition(|(_, ends_at)| *ends_at <= second);
        self.running = running;
        let over: Vec<(Job, i64)> = over;
        for (job, _) in &over {
            self.fixture.ends(job, second);
        }
        self.show_what_is_available();
    }

    fn one_more_asks(&mut self, factory: &mut Factory<'_>, second: i64) -> bool {
        if self.leaves() < Self::EACH {
            return false;
        }
        let small = Request {
            command: vec![String::from("small"), second.to_string()],
            memory_needed: self.declare_their_need.then_some(Self::EACH * GIB),
            ..self.fixture.request()
        };
        let Ok(job) = factory.launches(&small, second) else {
            return false;
        };
        self.fixture.os.set_held(&job.name, gib(Self::EACH));
        self.running.push((job, second + Self::RUN_FOR));
        self.started += 1;
        self.show_what_is_available();
        true
    }
}

#[test]
fn a_merge_check_starts_as_soon_as_the_running_jobs_leave_enough_though_small_ones_keep_coming() {
    starts_as_soon_as_enough_is_left_though_small_jobs_keep_coming(true);
}

#[test]
fn a_merge_check_starts_as_soon_though_the_small_jobs_that_keep_coming_declare_no_memory() {
    starts_as_soon_as_enough_is_left_though_small_jobs_keep_coming(false);
}

fn starts_as_soon_as_enough_is_left_though_small_jobs_keep_coming(declare_their_need: bool) {
    let fixture = Fixture::new();
    let mut lanes = fixture.other_factory(&[]);
    let mut lander = fixture.factory(&[]);
    let merge = merge_check_needing(&fixture, 8);
    let mut small = SmallJobs {
        fixture: &fixture,
        declare_their_need,
        running: Vec::new(),
        started: 0,
    };
    let first_ask = 60;
    let mut wait = WaitForRoom::new();
    let mut merging: Option<(Job, i64)> = None;
    let (seconds_enough_was_free, capture) = captured(|| {
        let mut enough_was_free = 0;
        for second in 0..first_ask + 60 {
            small.end_those_due(second);
            let in_time = (second - first_ask) % FIRST_IN_LINE_POLL.as_secs() == 0;
            if second >= first_ask && merging.is_none() {
                enough_was_free += i64::from(small.leaves() >= 8);
                if in_time && let Ok(job) = lander.asks(&merge, &mut wait, second) {
                    merging = Some((job, second));
                    break;
                }
            }
            let started = small.one_more_asks(&mut lanes, second);
            assert!(
                second < first_ask || !started || small.leaves() >= 8,
                "a small job took memory the merge check waits for at {second}"
            );
        }
        enough_was_free
    });
    assert!(
        small.started > 8,
        "small jobs were admitted while nobody waited"
    );
    let (merging, started_at) = merging.expect("the merge check never started");
    assert!(seconds_enough_was_free <= FIRST_IN_LINE_POLL.as_secs());
    let found = &capture.named(FOUND_ROOM_EVENT)[0];
    assert_eq!(found["merge_check"], "true");
    assert_eq!(
        found["waited_ms"],
        ((started_at - first_ask) * 1000).to_string()
    );
    let holds = capture.named(MEMORY_HOLD_EVENT);
    let events: Vec<&str> = holds.iter().map(|moved| moved["event"].as_str()).collect();
    assert_eq!(events, ["lacks_only_memory", "admitted"]);
    assert_eq!(holds[1]["held_ms"], found["waited_ms"]);
    fixture.os.set_held(&merging.name, gib(8));
    fixture.os.set_available(gib(4));
    assert!(lanes.room(started_at).memory_held_for_checks().is_empty());
    fixture.ends(&merging, started_at + 1);
    small.end_those_due(started_at + 1);
    assert!(small.one_more_asks(&mut lanes, started_at + 1));
}

#[test]
fn what_is_free_beyond_what_a_merge_check_waits_for_is_still_given_out() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[]);
    fixture.os.set_available(gib(20));
    let running = factory.launches(&fixture.needing(10), 0).unwrap();
    let merge = merge_check_needing(&fixture, 8);
    let mut wait = WaitForRoom::new();
    no_room(factory.asks(&merge, &mut wait, 1));
    let refused = no_room(factory.launches(&fixture.needing(1), 2));
    assert_eq!(
        refused.to_string(),
        "no room: it needs 1.0 GiB free, and the next memory that comes free goes first to a merge check that waits for it: 8.0 GiB for [\"merge-check\"] in /work, since 2027-01-15 08:00:01 UTC"
    );
    assert_eq!(
        refused.lacks().to_string(),
        "1.0 GiB of memory beside what is held for a merge check"
    );
    fixture.ends(&running, 4);
    no_room(factory.launches(&fixture.needing(10), 5));
    factory.launches(&fixture.needing(9), 6).unwrap();
    factory.asks(&merge, &mut wait, 7).unwrap();
}

#[test]
fn no_memory_is_held_for_a_merge_check_that_would_not_fit_with_every_job_ended() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[]);
    fixture.os.set_available(gib(20));
    let running = factory.launches(&fixture.needing(10), 0).unwrap();
    fixture.os.set_held(&running.name, gib(10));
    fixture.os.set_available(gib(10));
    let (mut too_large, mut fits) = (WaitForRoom::new(), WaitForRoom::new());
    no_room(factory.asks(&merge_check_needing(&fixture, 18), &mut too_large, 1));
    assert_eq!(factory.room(2).memory_held_for_checks(), []);
    let small = factory.launches(&fixture.needing(1), 2).unwrap();
    fixture.ends(&small, 3);
    no_room(factory.asks(&merge_check_needing(&fixture, 17), &mut fits, 4));
    assert_eq!(factory.room(5).memory_held_for_checks().len(), 1);
    no_room(factory.launches(&fixture.needing(1), 5));
}

#[test]
fn files_that_count_as_available_are_not_counted_again_as_what_a_job_gives_back_when_it_ends() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[]);
    fixture.os.set_available(gib(20));
    let running = factory.launches(&fixture.needing(10), 0).unwrap();
    fixture.os.set_held(&running.name, gib(4));
    fixture
        .os
        .set_with_files(&running.name, 10 * GIB, Some(10 * GIB));
    fixture.os.set_available(gib(16));
    let (mut too_large, mut fits) = (WaitForRoom::new(), WaitForRoom::new());
    no_room(factory.asks(&merge_check_needing(&fixture, 18), &mut too_large, 200));
    let room = factory.room(201);
    assert_eq!(
        room.promised[0].held,
        gib(10),
        "the running job is counted with its files"
    );
    assert_eq!(room.memory_held_for_checks(), []);
    no_room(factory.asks(&merge_check_needing(&fixture, 17), &mut fits, 202));
    assert_eq!(factory.room(203).memory_held_for_checks().len(), 1);
}

#[test]
fn a_factory_that_names_no_other_is_not_told_whose_check_memory_is_held_for() {
    let fixture = Fixture::new();
    let mut lander = fixture.factory(&[]);
    let mut trial = fixture.other_factory(&[]);
    fixture.os.unname_other_factories();
    fixture.os.set_available(gib(20));
    lander.launches(&fixture.needing(10), 0).unwrap();
    let merge = merge_check_needing(&fixture, 8);
    let mut wait = WaitForRoom::new();
    for second in [1, 6] {
        no_room(lander.asks(&merge, &mut wait, second));
        let own = lander.room(second).memory_held_for_checks();
        assert_eq!(own[0].command, merge.command, "a factory names its own");
    }

    let refused = no_room(trial.launches(&fixture.needing(1), 7)).to_string();
    assert!(
        refused.contains("8.0 GiB for [\"another-factorys-check\"] in another-factorys-folder, since 2027-01-15 08:00:01 UTC"),
        "{refused}"
    );
    let shown = serde_json::to_string(&trial.room(8)).unwrap();
    for told in [&refused, &shown] {
        assert!(!told.contains(&merge.command[0]), "{told}");
        assert!(!told.contains("/work"), "{told}");
    }
}

#[test]
fn memory_is_held_for_a_merge_check_that_fits_once_the_running_jobs_that_declare_none_end() {
    let fixture = Fixture::new();
    let mut lanes = fixture.other_factory(&[("heavy", 1)]);
    let mut lander = fixture.factory(&[("heavy", 1)]);
    fixture.os.set_available(gib(20));
    for undeclared in [fixture.request(), fixture.taking(&["heavy"])] {
        let running = lanes.launches(&undeclared, 0).unwrap();
        fixture.os.set_held(&running.name, gib(6));
    }
    fixture.os.set_available(gib(8));
    let (mut too_large, mut fits) = (WaitForRoom::new(), WaitForRoom::new());
    no_room(lander.asks(&merge_check_needing(&fixture, 18), &mut too_large, 1));
    assert_eq!(lander.room(2).memory_held_for_checks(), []);
    no_room(lander.asks(&merge_check_needing(&fixture, 8), &mut fits, 3));
    assert_eq!(lander.room(4).memory_held_for_checks().len(), 1);
    no_room(lanes.launches(&fixture.needing(1), 5));
}

#[test]
fn a_job_that_declares_no_memory_is_sized_by_its_earlier_run_while_memory_is_held_and_waits_without_one()
 {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[("heavy", 4)]);
    fixture.os.set_available(gib(24));
    let undeclared = |program: &str| Request {
        command: vec![program.to_owned()],
        ..fixture.taking(&["heavy"])
    };
    let slotless = Request {
        slots: Vec::new(),
        ..undeclared("seen")
    };
    let seen = factory.launches(&undeclared("seen"), 0).unwrap();
    fixture.os.set(
        &seen.name,
        Observed::Ended(End {
            how: How::Exited { code: 0 },
            ended_at: Some(at(1)),
            memory_peak: Some(4 * GIB),
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        }),
    );
    Jobs::new(&mut factory.store, &fixture.os)
        .observe(seen.id, at(1))
        .unwrap();
    let running = factory.launches(&fixture.needing(20), 2).unwrap();
    let merge = merge_check_needing(&fixture, 8);
    let mut wait = WaitForRoom::new();
    no_room(factory.asks(&merge, &mut wait, 3));

    let refused = no_room(factory.launches(&slotless, 4));
    assert_eq!(
        refused.to_string(),
        "no room: it declares no memory, and earlier runs of its command peaked at 4.0 GiB (the files the system keeps in memory for it are counted too, as none of those runs was read at least every 10s from launch to end), and the next memory that comes free goes first to a merge check that waits for it: 8.0 GiB for [\"merge-check\"] in /work, since 2027-01-15 08:00:03 UTC"
    );
    assert_eq!(
        refused.lacks().to_string(),
        "4.0 GiB of memory beside what is held for a merge check"
    );
    for unseen in [fixture.request(), undeclared("unseen")] {
        let refused = no_room(factory.launches(&unseen, 5));
        assert!(
            refused.to_string().starts_with(
                "no room: it declares no memory, and no earlier run of its command tells how much it uses, and the next memory"
            ),
            "{refused}"
        );
        assert_eq!(
            refused.lacks().to_string(),
            "memory beside what is held for a merge check"
        );
    }

    fixture.ends(&running, 6);
    no_room(factory.launches(&undeclared("unseen"), 7));
    let beside = factory.launches(&slotless, 8).unwrap();
    assert_eq!(beside.spec.memory_needed, None, "it still declared none");
    factory.launches(&undeclared("seen"), 8).unwrap();
    assert_eq!(factory.room(8).held_for_others(), 8 * GIB);
    no_room(factory.launches(&slotless, 9));
    factory.asks(&merge, &mut wait, 10).unwrap();
    factory.launches(&undeclared("unseen"), 11).unwrap();
    factory.launches(&fixture.request(), 11).unwrap();
}

#[test]
fn a_slot_kept_for_a_command_that_waits_behind_held_memory_goes_to_one_that_fits_beside_it() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[("heavy", 1)]);
    fixture.os.set_available(gib(20));
    let heavy = fixture.taking(&["heavy"]);
    let holder = factory.launches(&heavy, 0).unwrap();
    let running = factory.launches(&fixture.needing(10), 0).unwrap();
    let (mut merge, mut unseen) = (WaitForRoom::new(), WaitForRoom::new());
    no_room(factory.asks(&merge_check_needing(&fixture, 8), &mut merge, 1));
    no_room(factory.asks(&heavy, &mut unseen, 2));
    fixture.ends(&holder, 3);
    fixture.ends(&running, 3);
    no_room(factory.asks(&heavy, &mut unseen, 4));
    let sized = Request {
        slots: heavy.slots.clone(),
        ..fixture.needing(2)
    };
    factory.launches(&sized, 5).unwrap();
}

#[test]
fn a_job_that_runs_until_stopped_starts_beside_held_memory_and_its_own_is_not_counted_on() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[]);
    fixture.os.set_available(gib(20));
    let lane = |factory: &mut Factory<'_>, second| {
        Jobs::new(&mut factory.store, &fixture.os)
            .launch_until_stopped(&fixture.request(), "keeper", at(second))
            .unwrap()
    };
    let first = lane(&mut factory, 0);
    fixture.os.set_held(&first.name, gib(12));
    fixture.os.set_available(gib(8));
    let merge = merge_check_needing(&fixture, 8);
    let mut wait = WaitForRoom::new();
    no_room(factory.asks(&merge, &mut wait, 1));
    assert_eq!(factory.room(2).memory_held_for_checks(), []);
    let check = factory.launches(&fixture.request(), 3).unwrap();
    fixture.os.set_held(&check.name, gib(3));
    no_room(factory.asks(&merge, &mut wait, 4));
    assert_eq!(factory.room(5).memory_held_for_checks().len(), 1);
    no_room(factory.launches(&fixture.request(), 6));
    lane(&mut factory, 6);
}

#[test]
fn a_merge_check_that_also_lacks_its_slot_holds_no_memory_until_the_slot_is_free() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[("heavy", 1)]);
    fixture.os.set_available(gib(20));
    let running = factory.launches(&fixture.needing(10), 0).unwrap();
    let holder = factory.launches(&fixture.taking(&["heavy"]), 0).unwrap();
    let merge = Request {
        slots: vec![String::from("heavy")],
        ..merge_check_needing(&fixture, 8)
    };
    let mut wait = WaitForRoom::new();
    no_room(factory.asks(&merge, &mut wait, 1));
    let small = factory.launches(&fixture.needing(1), 2).unwrap();
    fixture.ends(&small, 3);
    fixture.ends(&holder, 3);
    no_room(factory.asks(&merge, &mut wait, 4));
    no_room(factory.launches(&fixture.needing(1), 5));
    factory.policy = limits(&[("heavy", 0)]);
    no_room(factory.asks(&merge, &mut wait, 7));
    let small = factory.launches(&fixture.needing(1), 8).unwrap();
    fixture.ends(&small, 9);
    factory.policy = limits(&[("heavy", 1)]);
    fixture.ends(&running, 9);
    factory.asks(&merge, &mut wait, 10).unwrap();
}

#[test]
fn memory_is_held_no_longer_for_a_merge_check_that_stopped_asking_or_left() {
    let fixture = Fixture::new();
    let lasts = PLACE_LASTS_UNHEARD.as_secs();
    let (mut silent, mut leaves) = (WaitForRoom::new(), WaitForRoom::new());
    let ((), capture) = captured(|| {
        let mut factory = fixture.factory(&[]);
        fixture.os.set_available(gib(20));
        factory.launches(&fixture.needing(10), 0).unwrap();
        let merge = merge_check_needing(&fixture, 8);
        no_room(factory.asks(&merge, &mut silent, 1));
        no_room(factory.launches(&fixture.needing(1), 1 + lasts));
        let small = factory.launches(&fixture.needing(1), 2 + lasts).unwrap();
        fixture.ends(&small, 3 + lasts);
        no_room(factory.asks(&merge, &mut leaves, 4 + lasts));
        no_room(factory.launches(&fixture.needing(1), 5 + lasts));
        leaves.leave("the owner stopped it", at(6 + lasts));
        factory.launches(&fixture.needing(1), 7 + lasts).unwrap();
    });
    let holds = capture.named(MEMORY_HOLD_EVENT);
    let events: Vec<&str> = holds.iter().map(|moved| moved["event"].as_str()).collect();
    assert_eq!(
        events,
        [
            "lacks_only_memory",
            "place_ended",
            "lacks_only_memory",
            "place_ended"
        ]
    );
}

#[test]
fn a_lanes_check_that_waits_for_memory_has_none_held_for_it() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[]);
    fixture.os.set_available(gib(20));
    factory.launches(&fixture.needing(10), 0).unwrap();
    let mut wait = WaitForRoom::new();
    no_room(factory.asks(&fixture.needing(8), &mut wait, 1));
    factory.launches(&fixture.needing(1), 2).unwrap();
    assert!(factory.room(3).line.is_empty());
}

#[test]
fn a_caller_whose_patience_ended_keeps_its_order_and_holds_nobody_back_until_it_asks_again() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[("heavy", 1)]);
    let tagged = Request {
        tag: Some(String::from("t7.a1.check")),
        ..fixture.taking(&["heavy"])
    };
    let heavy = fixture.taking(&["heavy"]);
    let holder = factory.launches(&heavy, 0).unwrap();
    let mut call = WaitForRoom::new();
    no_room(factory.asks(&tagged, &mut call, 1));
    call.leave_until_its_caller_asks_again("no room within 9m", at(2));
    let mut lane = WaitForRoom::new();
    no_room(factory.asks(&heavy, &mut lane, 3));
    fixture.ends(&holder, 4);
    let passed_it = factory.asks(&heavy, &mut lane, 5).unwrap();
    let (mut later, mut next_call) = (WaitForRoom::new(), WaitForRoom::new());
    no_room(factory.asks(&heavy, &mut later, 6));
    no_room(factory.asks(&tagged, &mut next_call, 7));
    fixture.ends(&passed_it, 8);
    no_room(factory.asks(&heavy, &mut later, 9));
    factory.asks(&tagged, &mut next_call, 10).unwrap();
    assert_eq!(factory.room(11).line.len(), 1);
}

#[test]
fn a_command_in_line_asks_more_often_when_it_is_next_and_one_in_no_line_keeps_its_pace() {
    let fixture = Fixture::new();
    fixture.os.set_available(gib(5));
    let mut factory = fixture.factory(&[("heavy", 1)]);
    let heavy = fixture.taking(&["heavy"]);
    factory.launches(&heavy, 0).unwrap();
    let (mut next, mut behind, mut for_memory) =
        (WaitForRoom::new(), WaitForRoom::new(), WaitForRoom::new());
    no_room(factory.asks(&heavy, &mut next, 1));
    no_room(factory.asks(&heavy, &mut behind, 1));
    no_room(factory.asks(&fixture.needing(9), &mut for_memory, 1));
    assert_eq!(next.asks_again_in(MAX_ROOM_POLL), FIRST_IN_LINE_POLL);
    assert_eq!(behind.asks_again_in(MAX_ROOM_POLL), DEFAULT_ROOM_POLL);
    assert_eq!(for_memory.asks_again_in(MAX_ROOM_POLL), MAX_ROOM_POLL);
}

#[test]
fn the_room_tells_each_waiting_commands_place_among_those_of_every_factory() {
    let fixture = Fixture::new();
    let mut ours = fixture.factory(&[("heavy", 1)]);
    let mut theirs = fixture.other_factory(&[("heavy", 1)]);
    let heavy = fixture.taking(&["heavy"]);
    ours.launches(&heavy, 0).unwrap();
    let (mut first, mut second) = (WaitForRoom::new(), WaitForRoom::new());
    let ((), capture) = captured(|| {
        no_room(theirs.asks(&heavy, &mut first, 1));
        no_room(ours.asks(&heavy, &mut second, 1));
    });
    let waits = capture.named(WAITS_FOR_ROOM_EVENT);
    let room = ours.room(2);
    let place = |place| {
        vec![jobs::PlaceFor {
            slot: String::from("heavy"),
            place,
            of: 2,
        }]
    };
    assert_eq!(room.places_of(&waits[0]["wait"]), place(1));
    assert_eq!(room.places_of(&waits[1]["wait"]), place(2));
    drop(first);
    assert_eq!(ours.room(3).line.len(), 1);
}

const WAITS_UNTIL_KILLED: &str = "WF_TEST_WAITS_UNTIL_KILLED_IN";
const WAITS_UNDER: &str = "WF_TEST_WAITS_UNDER";

fn heavy_is_taken_by_a_supervised_job(dir: &std::path::Path) -> (Supervised, JobName) {
    thirteen_gib_are_available_in(dir);
    let machine = supervised_in(dir);
    let name = JobName::new("wf-other-1").unwrap();
    machine
        .start(&JobSpec {
            slot_use: Default::default(),
            name: name.clone(),
            command: vec![String::from("sleep"), String::from("60")],
            dir: dir.to_owned(),
            env: BTreeMap::new(),
            output: dir.join("other.out"),
            memory_max: None,
            memory_needed: None,
            memory_earlier_peak: None,
            memory_earlier_curve: None,
            cpu_weight: None,
            launched_at: at(0),
            slots: vec![String::from("heavy")],
            stop_timeout: Duration::from_secs(5),
            time_limit: None,
            until_stopped: false,
            keeps_awake: false,
            sandbox: None,
        })
        .unwrap();
    (machine, name)
}

fn heavy_is_taken(dir: &std::path::Path) -> Systemd {
    machine_in(
        dir,
        "exit 0",
        &format!(
            "case \"$*\" in *show*) test -e {dir}/free || printf 'Id=wf-other-1.service\\nActiveState=active\\nSubState=running\\nEnvironment={}={dir} WF_SLOTS=heavy\\n';; esac",
            os::ADMITTED_IN_ENV,
            dir = dir.canonicalize().unwrap().display()
        ),
    )
}

#[test]
fn a_wait_made_only_to_be_killed_by_the_test_that_starts_it() {
    let Some(dir) = std::env::var_os(WAITS_UNTIL_KILLED).map(PathBuf::from) else {
        return;
    };
    let fixture = Fixture::new();
    let machine: Box<dyn Os> = if std::env::var(WAITS_UNDER).unwrap() == os::JOB_SUPERVISOR {
        Box::new(supervised_in(&dir))
    } else {
        Box::new(
            Systemd::new()
                .with_systemctl(dir.join("systemctl"))
                .with_meminfo(dir.join("meminfo"))
                .admitting_apart_in(&dir),
        )
    };
    let mut factory = Factory {
        store: fixture.other_store(),
        os: &*machine,
        policy: heavy_slots(1),
    };
    let mut wait = WaitForRoom::new();
    no_room(factory.asks(&fixture.taking(&["heavy"]), &mut wait, 0));
    std::fs::write(dir.join(ASKED), "").unwrap();
    std::thread::sleep(Duration::from_secs(30));
}

#[test]
fn a_waiting_process_that_is_killed_holds_nobody_back_from_the_next_ask_on() {
    let shared = tempfile::tempdir().unwrap();
    let machine = heavy_is_taken(shared.path());
    a_killed_waiter_holds_nobody_back(shared.path(), &machine, || {
        std::fs::write(shared.path().join("free"), "").unwrap();
    });
}

#[test]
fn a_waiting_process_that_is_killed_holds_nobody_back_under_the_job_supervisor_either() {
    let shared = tempfile::tempdir().unwrap();
    let (machine, holder) = heavy_is_taken_by_a_supervised_job(shared.path());
    a_killed_waiter_holds_nobody_back(shared.path(), &machine, || {
        machine.forget(&holder, None).unwrap();
    });
}

fn a_killed_waiter_holds_nobody_back(
    shared: &std::path::Path,
    machine: &dyn Os,
    free_the_slot: impl Fn(),
) {
    let mut waiter = command_in_world(std::env::args_os().next().unwrap(), shared)
        .args([
            "--exact",
            "a_wait_made_only_to_be_killed_by_the_test_that_starts_it",
        ])
        .env(WAITS_UNTIL_KILLED, shared)
        .env(WAITS_UNDER, machine.runner_name())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let asked = shared.join(ASKED);
    let mut looks_left = 1500;
    while !asked.exists() && looks_left > 0 {
        looks_left -= 1;
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(asked.exists(), "the other process never asked for the slot");
    free_the_slot();
    let fixture = Fixture::new();
    let mut factory = Factory {
        store: fixture.store(),
        os: machine,
        policy: heavy_slots(1),
    };
    let heavy = that_every_runner_can_run(fixture.taking(&["heavy"]), shared);
    let refused = no_room(factory.launches(&heavy, 1));
    assert_eq!(refused.standing.goes_first.len(), 1, "{refused}");
    waiter.kill().unwrap();
    waiter.wait().unwrap();
    let (launched, capture) = captured(|| factory.launches(&heavy, 2));
    let launched = launched.unwrap();
    assert_eq!(launched.state, State::Launching, "{:?}", launched.ending);
    let ended = capture.named(PLACE_IN_LINE_EVENT);
    assert_eq!(ended[0]["event"], "process_gone");
    assert_eq!(machine.line(), Ok(Vec::new()));
}

fn cannot_grow(store: &Store) {
    let conn = store.sql().unwrap();
    let pages: i64 = conn
        .pragma_query_value(None, "page_count", |row| row.get(0))
        .unwrap();
    conn.pragma_update_and_check(None, "max_page_count", pages, |_| Ok(()))
        .unwrap();
    conn.execute_batch(
        "CREATE TEMP TRIGGER needs_more_room AFTER INSERT ON main.transition BEGIN
           INSERT INTO meta (key, value) VALUES ('more', printf('%.*c', 1000000, 'x'));
         END",
    )
    .unwrap();
}

#[test]
fn only_a_store_opened_to_show_tells_an_end_it_has_no_room_to_record_and_it_stays_to_be_recorded() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let job = Jobs::new(&mut store, &fixture.os)
        .launch(&fixture.request(), "owner", at(0))
        .unwrap();
    fixture.os.set(&job.name, ended(How::Exited { code: 0 }, 5));

    cannot_grow(&store);
    let refused = Jobs::new(&mut store, &fixture.os)
        .observe(job.id, at(6))
        .unwrap_err();
    assert!(
        matches!(&refused, Error::Sqlite(error) if store::is_a_refused_write(error)),
        "{refused:?}"
    );
    assert_eq!(store.not_written(), None);
    drop(store);

    let mut store = Store::open_to_show(&fixture.path(), Uuid::from_u128(STORE_ID)).unwrap();
    cannot_grow(&store);
    let seen = Jobs::new(&mut store, &fixture.os)
        .observe(job.id, at(6))
        .unwrap();
    assert_eq!(seen.state, State::Exited);
    assert_eq!(store.not_written(), Some("database or disk is full"));
    assert_eq!(fixture.transitions(), 0);
    assert!(fixture.os.forgets().is_empty(), "its end can still be read");
    drop(store);

    let mut store = fixture.store();
    let recorded = Jobs::new(&mut store, &fixture.os)
        .observe(job.id, at(7))
        .unwrap();
    assert_eq!(recorded, seen);
    assert_eq!(fixture.transitions(), 1);
}

#[test]
fn a_job_that_ends_red_below_the_disk_floor_keeps_the_disk_it_ended_on() {
    let floor = 10 * GIB;
    for (free, code, kept) in [
        (floor - 1, 1, true),
        (floor, 1, false),
        (floor - 1, 0, false),
    ] {
        let fixture = Fixture::new();
        let mut store = fixture.store();
        fixture.os.set_available(gib(20));
        let total = 900 * GIB;
        let job = Jobs::new(&mut store, &fixture.os)
            .launch(&fixture.needing(2), "lane", at(0))
            .unwrap();
        let disk = os::Disk { free, total };
        fixture.os.set_disk(Ok(disk));
        fixture.os.set(&job.name, ended(How::Exited { code }, 1));
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        jobs.observe(job.id, at(1)).unwrap();
        let ending = jobs.show(job.id).unwrap().0.ending.unwrap();
        assert_eq!(ending.ended, jobs::Ended::Exited { code });
        assert_eq!(
            ending.full_disk,
            kept.then(|| jobs::DiskSpace::from(disk)),
            "exit {code} with {free} free"
        );
    }
}

#[test]
fn a_hold_begins_beside_memory_held_for_a_merge_check_as_it_needs_next_to_none() {
    let fixture = Fixture::new();
    let mut factory = fixture.factory(&[("phone", 1)]);
    let limits = fixture.dir.path().join("machine.toml");
    std::fs::write(&limits, "[slots]\nphone = 1\n").unwrap();
    fixture.os.set_available(gib(24));
    factory.launches(&fixture.needing(20), 0).unwrap();
    let merge = merge_check_needing(&fixture, 8);
    let mut wait = WaitForRoom::new();
    no_room(factory.asks(&merge, &mut wait, 1));
    let phone = fixture.taking(&["phone"]);
    no_room(factory.launches(&phone, 2));
    let policy = jobs::Policy {
        machine_file: Some(limits),
        ..jobs::Policy::default()
    };
    let held_for = os::HeldFor {
        pid: 7,
        program: String::from("agent"),
        why: String::from("a test"),
    };
    Jobs::new(&mut factory.store, &fixture.os)
        .with_policy(policy)
        .taking_slots(jobs::TakesSlots::Holding(held_for))
        .launch(&phone, "test", at(3))
        .unwrap();
}
