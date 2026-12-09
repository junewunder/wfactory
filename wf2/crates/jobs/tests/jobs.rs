#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::Timestamp;
use jobs::{Ended, Error, Job, JobId, Jobs, Request};
use machines::job::State;
use os::{End, How, JobName, JobSpec, Memory, Observed, Os, Scripted, StartError, Unreachable};
use store::Store;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry};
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
            command: vec![String::from("make"), String::from("check")],
            dir: PathBuf::from("/work"),
            env: BTreeMap::from([
                (String::from("PATH"), String::from("/usr/bin")),
                (String::from("TOKEN"), String::from("hunter2")),
            ]),
            output_dir: self.dir.path().join("jobs"),
            memory_max: Some(1 << 30),
            stop_timeout: Duration::from_secs(10),
            tag: None,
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

    fixture.os.set(&job.name, Observed::Running { pid: 42 });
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
    fixture.os.set(&job.name, Observed::Running { pid: 1 });
    jobs.observe(job.id, at(1)).unwrap();
    fixture
        .os
        .set(&job.name, ended(How::Signaled { signal: 9 }, 2));
    let done = jobs.observe(job.id, at(3)).unwrap();
    assert_eq!(done.state, State::Exited);
    assert_eq!(done.ending.unwrap().ended, Ended::Signaled { signal: 9 });
    assert_eq!(steps(&jobs, job.id)[1].3, "signal 9");
}

#[test]
fn a_start_the_os_refuses_is_lost_with_the_error() {
    let fixture = Fixture::new();
    fixture.os.fail_start(StartError::Refused {
        name: JobName::new(format!("{PREFIX}1")).unwrap(),
        message: String::from("no such directory"),
    });
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    assert_eq!(job.state, State::Lost);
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
}

#[test]
fn unknown_in_each_live_state_changes_nothing_and_writes_no_transition() {
    let fixture = Fixture::new();
    let capture = Capture::default();
    let subscriber = Registry::default().with(capture.clone());
    tracing::subscriber::with_default(subscriber, || {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let unknown = || Observed::Unknown {
            why: String::from("systemctl gave no answer within 5s"),
        };
        let launching = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        let running = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        let stopping = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        fixture.os.set(&running.name, Observed::Running { pid: 2 });
        fixture.os.set(&stopping.name, Observed::Running { pid: 3 });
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
fn absent_while_running_is_vanished_and_lost() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(&job.name, Observed::Running { pid: 5 });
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
fn out_of_memory_is_killed() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(&job.name, Observed::Running { pid: 5 });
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
    fixture.os.set(&job.name, Observed::Running { pid: 5 });
    jobs.observe(job.id, at(1)).unwrap();
    let stopping = jobs.stop(job.id, "owner", "not needed", at(2)).unwrap();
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
    fixture.os.set(&job.name, Observed::Running { pid: 5 });
    jobs.observe(job.id, at(1)).unwrap();
    fixture.os.unreachable("bus jammed");
    let stopping = jobs.stop(job.id, "owner", "", at(2)).unwrap();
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
fn stopping_a_final_job_is_illegal_and_leaves_no_trace() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(&job.name, ended(How::Exited { code: 0 }, 1));
    jobs.observe(job.id, at(1)).unwrap();
    let transitions = fixture.transitions();
    let refused = jobs.stop(job.id, "owner", "", at(2)).unwrap_err();
    assert!(matches!(refused, Error::Illegal(_)), "{refused:?}");
    assert_eq!(refused.to_string(), "job: cannot stop while exited");
    assert_eq!(fixture.transitions(), transitions);
    assert!(fixture.os.stops().is_empty());
    assert!(matches!(
        jobs.stop(JobId(99), "owner", "", at(2)),
        Err(Error::NoSuchJob(JobId(99)))
    ));
}

#[test]
fn sweep_forgets_orphans_and_final_leftovers_and_never_a_live_job() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = Jobs::new(&mut store, &fixture.os);
    let live = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    let done = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
    fixture.os.set(&live.name, Observed::Running { pid: 5 });
    fixture
        .os
        .set(&done.name, ended(How::Exited { code: 0 }, 1));
    jobs.observe_all(at(1)).unwrap();
    fixture
        .os
        .set(&done.name, ended(How::Exited { code: 0 }, 1));
    let orphan = JobName::new(format!("{PREFIX}99")).unwrap();
    let elsewhere = JobName::new("wf-0badf00d-1").unwrap();
    fixture.os.set(&orphan, Observed::Running { pid: 6 });
    fixture.os.set(&elsewhere, Observed::Running { pid: 7 });
    let forgets_before = fixture.os.forgets().len();
    let swept: BTreeSet<JobName> = jobs.sweep().unwrap().into_iter().collect();
    assert_eq!(swept, BTreeSet::from([orphan.clone(), done.name.clone()]));
    let forgotten = fixture.os.forgets()[forgets_before..].to_vec();
    assert!(!forgotten.contains(&live.name));
    assert!(!forgotten.contains(&elsewhere));
    assert_eq!(fixture.os.observe(&live.name), Observed::Running { pid: 5 });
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

struct CrashesOnStart(Scripted);

impl Os for CrashesOnStart {
    fn start(&self, _spec: &JobSpec) -> Result<(), StartError> {
        panic!("the process died between the commit and the start");
    }

    fn observe(&self, name: &JobName) -> Observed {
        self.0.observe(name)
    }

    fn stop(&self, name: &JobName) -> Result<(), Unreachable> {
        self.0.stop(name)
    }

    fn forget(&self, name: &JobName) -> Result<(), Unreachable> {
        self.0.forget(name)
    }

    fn names(&self, prefix: &str) -> Result<Vec<JobName>, Unreachable> {
        self.0.names(prefix)
    }

    fn memory_available(&self) -> Memory {
        self.0.memory_available()
    }

    fn memory_held(&self, name: &JobName) -> Memory {
        self.0.memory_held(name)
    }
}

#[test]
fn a_crash_between_the_commit_and_the_start_leaves_a_row_that_times_out_as_lost() {
    let fixture = Fixture::new();
    let crashing = CrashesOnStart(Scripted::new());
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
fn reaching_a_final_state_logs_one_job_ended_with_its_numbers() {
    let fixture = Fixture::new();
    let capture = Capture::default();
    let subscriber = Registry::default().with(capture.clone());
    tracing::subscriber::with_default(subscriber, || {
        let mut store = fixture.store();
        let mut jobs = Jobs::new(&mut store, &fixture.os);
        let job = jobs.launch(&fixture.request(), "owner", at(0)).unwrap();
        fixture.os.set(&job.name, Observed::Running { pid: 5 });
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
}

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let mut fields = Fields::new();
        event.record(&mut FieldVisitor(&mut fields));
        self.0
            .lock()
            .unwrap()
            .push((event.metadata().name().to_owned(), fields));
    }
}

#[test]
fn two_stores_made_in_the_same_minute_get_different_job_name_prefixes() {
    let first = jobs::name_prefix("019a2535-9b41-753a-a60c-64e77f8c9b6f");
    let second = jobs::name_prefix("019a2535-9b42-7f01-8d2e-0b1c2d3e4f50");
    assert_eq!(first, "wf-7f8c9b6f-");
    assert_eq!(second, "wf-2d3e4f50-");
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
