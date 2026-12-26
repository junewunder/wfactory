#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use jiff::SignedDuration;
use lane::{
    Clock, DevServer, DevServers, Error, ReadyWhen, ServerReadiness, StartedDevServer, VirtualClock,
};
use machines::job::State;
use os::{End, How, Observed};
use store::Store;
use support::Harness;
use test_services::Scripted;
use uuid::Uuid;

const UP: Observed = Observed::Running {
    pid: 9,
    memory_in_use: None,
};

struct Place {
    named: Vec<DevServer>,
    checkout: PathBuf,
    state_dir: PathBuf,
    db: PathBuf,
    os: Arc<Scripted>,
    clock: Arc<VirtualClock>,
}

impl Place {
    fn of(harness: &Harness) -> Place {
        drop(harness.store());
        harness.os.on_start(|_| vec![UP]);
        Place {
            named: vec![
                DevServer::new("web", ["serve", "--open"], 2 << 30),
                DevServer::new("web2", ["serve"], 1 << 30),
            ],
            checkout: harness.root.clone(),
            state_dir: harness.state_dir.clone(),
            db: harness.db.clone(),
            os: harness.os.clone(),
            clock: harness.clock.clone(),
        }
    }

    fn at(&self, checkout: &Path) -> Place {
        Place {
            named: self.named.clone(),
            checkout: checkout.to_path_buf(),
            state_dir: self.state_dir.clone(),
            db: self.db.clone(),
            os: self.os.clone(),
            clock: self.clock.clone(),
        }
    }

    fn servers<T>(&self, work: impl FnOnce(&mut DevServers<'_>) -> T) -> T {
        let mut store = Store::open(&self.db, Uuid::nil()).unwrap();
        work(&mut DevServers {
            named: &self.named,
            checkout: &self.checkout,
            store: &mut store,
            os: &*self.os,
            clock: &*self.clock,
            state_dir: &self.state_dir,
            env: &BTreeMap::new(),
            stop_timeout: Duration::from_secs(10),
            actor: "test",
        })
    }

    fn start(&self, name: &str) -> (i64, bool) {
        let started = self.servers(|servers| servers.start(name)).unwrap();
        assert!(started.now.is_up(), "{started:?}");
        (started.now.last_run.unwrap().job.0, started.already_running)
    }

    fn ready_when(self, when: ReadyWhen) -> Place {
        let named = self.named.iter().cloned();
        Place {
            named: named
                .map(|server| server.ready_when(when.clone()))
                .collect(),
            ..self
        }
    }

    fn started(&self) -> StartedDevServer {
        self.servers(|servers| servers.start("web")).unwrap()
    }

    fn shown_readiness(&self) -> ServerReadiness {
        let now = self.servers(|servers| servers.show("web")).unwrap();
        now.last_run.unwrap().readiness
    }

    fn once_passed(
        &self,
        wait: SignedDuration,
        happens: impl Fn(&os::JobSpec) + Send + Sync + 'static,
    ) {
        let from = self.clock.now();
        let os = self.os.clone();
        let happened = AtomicBool::new(false);
        self.clock.on_sleep(move |now| {
            if now.duration_since(from) >= wait && !happened.swap(true, Ordering::SeqCst) {
                happens(os.starts().last().unwrap());
            }
        });
    }

    fn state(&self, name: &str) -> Option<State> {
        let now = self.servers(|servers| servers.show(name)).unwrap();
        now.last_run.map(|run| run.state)
    }
}

fn ended(code: i32) -> Observed {
    Observed::Ended(End {
        how: How::Exited { code },
        ended_at: None,
        memory_peak: None,
        cpu_ns: None,
        timed_out: false,
        asleep: None,
    })
}

#[test]
fn a_start_that_another_overtakes_after_its_look_names_the_others_job_and_starts_none() {
    let harness = Harness::new();
    let place = Place::of(&harness);
    let other = place.at(&place.checkout);
    let overtaken = Arc::new(AtomicBool::new(false));
    let acted = overtaken.clone();
    harness.os.on_disk(move || {
        if !acted.swap(true, Ordering::SeqCst) {
            assert_eq!(other.start("web"), (1, false));
        }
        Ok(os::Disk {
            free: 400 << 30,
            total: 500 << 30,
        })
    });
    assert_eq!(place.start("web"), (1, true));
    assert!(overtaken.load(Ordering::SeqCst));
    assert_eq!(harness.os.starts().len(), 1);
}

#[test]
fn each_checkout_and_each_name_has_a_server_of_its_own_with_its_cap_and_no_time_limit() {
    let harness = Harness::new();
    let here = Place::of(&harness);
    let elsewhere = tempfile::tempdir().unwrap();
    let there = here.at(elsewhere.path());
    assert_eq!(here.start("web"), (1, false));
    assert_eq!(there.start("web"), (2, false));
    assert_eq!(here.start("web2"), (3, false));
    assert_eq!(here.start("web"), (1, true));

    let starts = harness.os.starts();
    assert_eq!(starts[0].memory_max, Some(2 << 30));
    assert_eq!(starts[0].time_limit, None);
    assert_eq!(starts[0].command, ["serve", "--open"]);
    assert_eq!(starts[0].dir, here.checkout.canonicalize().unwrap());
    assert_eq!(starts[1].dir, elsewhere.path().canonicalize().unwrap());

    harness.os.on_stop(|_| Some(Observed::Absent));
    let stopped = here.servers(|servers| servers.stop("web")).unwrap();
    assert!(stopped.was_running && stopped.now.has_ended());
    assert_eq!(here.state("web"), Some(State::Stopped));
    assert_eq!(there.state("web"), Some(State::Running));
    assert_eq!(here.state("web2"), Some(State::Running));
}

#[test]
fn a_checkout_named_through_a_link_is_the_same_checkout() {
    let harness = Harness::new();
    let place = Place::of(&harness);
    let links = tempfile::tempdir().unwrap();
    let link = links.path().join("repo");
    std::os::unix::fs::symlink(&place.checkout, &link).unwrap();
    assert_eq!(place.start("web"), (1, false));
    assert_eq!(place.at(&link).start("web"), (1, true));
}

#[test]
fn a_server_that_died_is_shown_with_its_last_lines_and_a_start_begins_another() {
    let harness = Harness::new();
    let place = Place::of(&harness);
    let never = place.servers(|servers| servers.show("web")).unwrap();
    assert!(never.in_words().contains("has not been started"));
    assert_eq!(place.start("web"), (1, false));
    let died = harness.os.starts().remove(0);
    std::fs::write(&died.output, "listening\nport taken\n").unwrap();
    harness.os.set(&died.name, ended(3));

    let shown = place.servers(|servers| servers.show("web")).unwrap();
    let words = shown.in_words();
    assert!(
        words.contains("is not running: job 1 ended at")
            && words.contains("exit code 3")
            && words.contains(&died.output.display().to_string())
            && words.ends_with("listening\nport taken"),
        "{words}"
    );
    assert_eq!(place.start("web"), (2, false));
    assert_eq!(place.state("web"), Some(State::Running));
}

#[test]
fn a_start_waits_for_a_server_that_is_being_stopped_and_starts_none_beside_it() {
    let harness = Harness::new();
    let place = Place::of(&harness);
    place.start("web");
    let name = harness.os.starts()[0].name.clone();
    let stopped = place.servers(|servers| servers.stop("web")).unwrap();
    assert!(
        stopped.in_words().starts_with("not ended yet"),
        "{stopped:?}"
    );
    let refused = place.servers(|servers| servers.start("web")).unwrap_err();
    assert!(
        matches!(refused, Error::DevServerStillStops { job: 1, .. }),
        "{refused}"
    );
    assert_eq!(harness.os.starts().len(), 1);
    harness.os.set(&name, Observed::Absent);
    assert_eq!(place.start("web"), (2, false));
}

#[test]
fn what_does_not_run_is_nothing_to_stop_and_a_name_nobody_gave_lists_those_there_are() {
    let harness = Harness::new();
    let place = Place::of(&harness);
    let stopped = place.servers(|servers| servers.stop("web")).unwrap();
    assert!(!stopped.was_running && stopped.now.has_ended());
    let refused = place.servers(|servers| servers.start("api")).unwrap_err();
    assert!(refused.to_string().contains("web, web2"), "{refused}");
    assert!(harness.os.starts().is_empty());
}

fn prints(job: &os::JobSpec, text: &str) {
    let log = std::fs::File::options()
        .append(true)
        .create(true)
        .open(&job.output);
    log.unwrap().write_all(text.as_bytes()).unwrap();
}

fn readiness(started: &StartedDevServer) -> &ServerReadiness {
    &started.now.last_run.as_ref().unwrap().readiness
}

const AFTER_TWO_SECONDS: SignedDuration = SignedDuration::from_secs(2);
const SOON_AFTER_MS: std::ops::RangeInclusive<i64> = 2000..=2200;

#[test]
fn a_start_answers_right_after_the_server_prints_its_line_and_the_next_one_without_a_wait() {
    let harness = Harness::new();
    let place = Place::of(&harness).ready_when(ReadyWhen::log_has("ready in"));
    place.once_passed(AFTER_TWO_SECONDS, |job| prints(job, "web ready in 9 ms\n"));
    let started = place.started();
    let ServerReadiness::Ready { within_ms } = *readiness(&started) else {
        panic!("{started:?}");
    };
    assert!(SOON_AFTER_MS.contains(&within_ms), "{within_ms}");
    assert!(SOON_AFTER_MS.contains(&started.waited_ms), "{started:?}");
    assert!(started.may_be_used());
    let words = started.in_words();
    assert!(
        words.starts_with("started and ready: ")
            && words.contains("It is ready, and was within 2s")
            && words.contains("of its start."),
        "{words}"
    );

    let again = place.started();
    assert_eq!((again.already_running, again.waited_ms), (true, 0));
    assert_eq!(*readiness(&again), ServerReadiness::Ready { within_ms });
    assert_eq!(
        place.shown_readiness(),
        ServerReadiness::Ready { within_ms }
    );
}

#[test]
fn a_server_that_ends_before_it_is_ready_is_answered_at_once_with_its_last_lines() {
    let harness = Harness::new();
    let place = Place::of(&harness).ready_when(ReadyWhen::log_has("ready in"));
    let os = harness.os.clone();
    place.once_passed(AFTER_TWO_SECONDS, move |job| {
        prints(job, "port taken\n");
        os.set(&job.name, ended(3));
    });
    let started = place.started();
    assert!(SOON_AFTER_MS.contains(&started.waited_ms), "{started:?}");
    assert!(!started.may_be_used());
    let words = started.in_words();
    assert!(
        words.starts_with("started, and it ended: ")
            && words.contains("exit code 3")
            && words.contains("It was not seen ready")
            && words.ends_with("port taken"),
        "{words}"
    );
}

#[test]
fn the_line_of_an_earlier_start_does_not_make_the_next_one_ready() {
    let harness = Harness::new();
    let place = Place::of(&harness).ready_when(ReadyWhen::log_has("ready in"));
    place.once_passed(SignedDuration::ZERO, |job| prints(job, "ready in 9 ms\n"));
    assert!(place.started().may_be_used());
    let first = harness.os.starts().remove(0);
    harness.os.set(&first.name, ended(0));
    assert!(matches!(
        place.shown_readiness(),
        ServerReadiness::Ready { .. }
    ));

    place.once_passed(AFTER_TWO_SECONDS, |job| prints(job, "still building\n"));
    let second = place.started();
    assert!(
        !second.already_running && !second.may_be_used(),
        "{second:?}"
    );
    assert!(second.waited_ms >= 60_000, "{second:?}");
    let words = second.in_words();
    assert!(
        words.starts_with("started, still running and not ready after a wait of 1m")
            && words.contains("its log does not have \"ready in\"")
            && words.contains("still building"),
        "{words}"
    );
    prints(&harness.os.starts()[1], "ready in 9 ms\n");
    assert!(matches!(
        place.shown_readiness(),
        ServerReadiness::Ready { .. }
    ));
}

#[test]
fn a_factory_says_how_long_a_start_waits() {
    let harness = Harness::new();
    let mut place = Place::of(&harness).ready_when(ReadyWhen::log_has("ready in"));
    for server in &mut place.named {
        *server = server.clone().ready_within(SignedDuration::from_secs(5));
    }
    assert_eq!(place.started().waited_ms, 5000);
}

#[test]
fn an_address_makes_a_server_ready_only_while_its_own_processes_hold_it() {
    let harness = Harness::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let place = Place::of(&harness).ready_when(ReadyWhen::accepts(&address));
    let started = place.started();
    let ServerReadiness::NotReady { why } = readiness(&started) else {
        panic!("another program's address made the server ready: {started:?}");
    };
    assert!(
        why.contains("cannot tell") && why.contains(&address),
        "{why}"
    );
    assert!(!started.may_be_used() && started.now.is_up());

    let job = harness.os.starts().remove(0).name;
    harness.os.set_job_of_process(std::process::id(), &job);
    let again = place.started();
    assert_eq!((again.already_running, again.waited_ms), (true, 0));
    assert!(again.may_be_used(), "{again:?}");

    drop(listener);
    let gone = place.shown_readiness();
    assert!(
        matches!(gone, ServerReadiness::NoLongerReady { .. }),
        "{gone:?}"
    );
    harness.os.set(&job, ended(0));
    assert!(matches!(
        place.shown_readiness(),
        ServerReadiness::Ready { .. }
    ));
}

#[test]
fn without_a_way_to_know_a_start_answers_at_once_and_says_that_readiness_is_unknown() {
    let harness = Harness::new();
    let place = Place::of(&harness);
    let started = place.started();
    assert_eq!((started.waited_ms, started.may_be_used()), (0, true));
    let words = started.in_words();
    assert!(
        words.starts_with("started: ") && words.contains("Whether it is ready is unknown"),
        "{words}"
    );
}

#[test]
fn a_server_that_another_stops_while_a_start_waits_is_not_called_ended_before_it_is() {
    let harness = Harness::new();
    let place = Place::of(&harness).ready_when(ReadyWhen::log_has("ready in"));
    let other = place.at(&place.checkout);
    place.once_passed(AFTER_TWO_SECONDS, move |_| {
        other.servers(|servers| servers.stop("web")).unwrap();
    });
    let started = place.started();
    assert!(!started.may_be_used());
    let words = started.in_words();
    assert!(
        words.starts_with("started, and it is being stopped: "),
        "{words}"
    );
}
