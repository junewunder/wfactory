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
    Clock, DevServer, DevServers, Error, HeldPort, ReadyWhen, ServerReadiness, StartedDevServer,
    VirtualClock,
};
use machines::job::State;
use os::{End, How, Observed, PortHolder};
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
        let started = self
            .servers(|servers| servers.start(name, HeldPort::Refuse))
            .unwrap();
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
        self.try_web(HeldPort::Refuse).unwrap()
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
    let refused = place
        .servers(|servers| servers.start("web", HeldPort::Refuse))
        .unwrap_err();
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
    let refused = place
        .servers(|servers| servers.start("api", HeldPort::Refuse))
        .unwrap_err();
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

fn program(pid: u32) -> PortHolder {
    PortHolder::Process {
        pid,
        command: String::from("other --serve"),
    }
}

fn ports_of(started: &StartedDevServer) -> Vec<u16> {
    started.now.ports.iter().map(|kept| kept.port).collect()
}

impl Place {
    fn asking(harness: &Harness, asks: &[(&str, std::ops::RangeInclusive<u16>)]) -> Place {
        let mut place = Place::of(harness);
        harness.os.on_stop(|_| Some(Observed::Absent));
        place.named[0] = asks
            .iter()
            .fold(place.named[0].clone(), |web, (env, from)| {
                web.port(env, from.clone())
            });
        place
    }

    fn try_web(&self, held: HeldPort) -> Result<StartedDevServer, Error> {
        self.servers(|servers| servers.start("web", held))
    }

    fn web_ports(&self) -> Vec<u16> {
        ports_of(&self.try_web(HeldPort::Refuse).unwrap())
    }

    fn stop_web(&self) {
        let stopped = self.servers(|servers| servers.stop("web")).unwrap();
        assert!(stopped.was_running && stopped.now.has_ended());
    }
}

#[test]
fn a_checkout_keeps_its_port_over_a_stop_while_another_checkout_is_given_one() {
    let harness = Harness::new();
    let here = Place::asking(&harness, &[("PORT", 4000..=4009)]);
    let elsewhere = tempfile::tempdir().unwrap();
    let there = here.at(elsewhere.path());
    assert_eq!(here.web_ports(), [4000]);
    here.stop_web();
    assert_eq!(there.web_ports(), [4001]);
    let again = here.try_web(HeldPort::Refuse).unwrap();
    assert_eq!(ports_of(&again), [4000]);
    assert!(
        again
            .in_words()
            .contains("Its address is localhost:4000 (PORT)."),
        "{}",
        again.in_words()
    );
    let shown = here.servers(|servers| servers.show("web")).unwrap();
    assert_eq!(shown.ports, again.now.ports);
    let passed: Vec<String> = harness
        .os
        .starts()
        .iter()
        .map(|start| start.env["PORT"].clone())
        .collect();
    assert_eq!(passed, ["4000", "4001", "4000"]);
}

#[test]
fn checkouts_that_start_at_the_same_moment_get_different_ports() {
    const CHECKOUTS: usize = 8;
    let harness = Harness::new();
    let place = Place::asking(&harness, &[("PORT", 4000..=4007)]);
    let trees: Vec<_> = (0..CHECKOUTS)
        .map(|_| tempfile::tempdir().unwrap())
        .collect();
    let together = std::sync::Barrier::new(CHECKOUTS);
    let mut given: Vec<u16> = std::thread::scope(|scope| {
        let starting: Vec<_> = trees
            .iter()
            .map(|tree| {
                let (there, together) = (place.at(tree.path()), &together);
                scope.spawn(move || {
                    together.wait();
                    there.web_ports()
                })
            })
            .collect();
        starting
            .into_iter()
            .flat_map(|starting| starting.join().unwrap())
            .collect()
    });
    given.sort_unstable();
    assert_eq!(given, (4000..=4007).collect::<Vec<u16>>());
}

#[test]
fn a_kept_port_that_another_program_holds_is_refused_with_its_name_and_replaced_only_if_told() {
    let harness = Harness::new();
    let place = Place::asking(
        &harness,
        &[("PORT", 4000..=4009), ("HMR_PORT", 4000..=4009)],
    );
    assert_eq!(place.web_ports(), [4000, 4001]);
    place.stop_web();
    harness
        .os
        .set_listening([(4000, program(77)), (4002, PortHolder::OutOfSight)]);
    let refused = place.try_web(HeldPort::Refuse).unwrap_err().to_string();
    assert!(
        refused.contains("process 77 (`other --serve`) listens on port 4000")
            && refused.contains("--replace-held-port"),
        "{refused}"
    );
    assert_eq!(harness.os.starts().len(), 1);
    let shown = place.servers(|servers| servers.show("web")).unwrap();
    assert_eq!(shown.ports[0].port, 4000);

    let replaced = place.try_web(HeldPort::Replace).unwrap();
    assert_eq!(ports_of(&replaced), [4003, 4001]);
    place.stop_web();
    harness.os.set_listening([]);
    assert_eq!(
        ports_of(&place.try_web(HeldPort::Replace).unwrap()),
        [4003, 4001]
    );
}

#[test]
fn a_full_range_is_refused_with_who_holds_it_until_a_checkout_is_gone() {
    let harness = Harness::new();
    let here = Place::asking(&harness, &[("PORT", 4000..=4001)]);
    let elsewhere = tempfile::tempdir().unwrap();
    harness.os.set_listening([(4001, program(77))]);
    let there = here.at(elsewhere.path());
    assert_eq!(there.web_ports(), [4000]);
    let refused = here.try_web(HeldPort::Refuse).unwrap_err().to_string();
    let holder = elsewhere.path().canonicalize().unwrap();
    assert!(
        refused.contains("no port from 4000 to 4001 is free for PORT")
            && refused.contains(&format!(
                "4000 is held by the checkout {}",
                holder.display()
            ))
            && refused.contains("4001 is held by process 77"),
        "{refused}"
    );
    assert_eq!(harness.os.starts().len(), 1);
    elsewhere.close().unwrap();
    assert_eq!(here.web_ports(), [4000]);
}

#[test]
fn a_port_outside_a_changed_range_or_for_a_name_no_longer_asked_is_given_back() {
    let harness = Harness::new();
    let before = Place::asking(&harness, &[("PORT", 4000..=4000), ("OLD", 4001..=4001)]);
    assert_eq!(before.web_ports(), [4000, 4001]);
    before.stop_web();
    let after = Place::asking(&harness, &[("PORT", 4001..=4001)]);
    assert_eq!(after.web_ports(), [4001]);
    let elsewhere = tempfile::tempdir().unwrap();
    let there = Place::asking(&harness, &[("PORT", 4000..=4000)]).at(elsewhere.path());
    assert_eq!(there.web_ports(), [4000]);
}

#[test]
fn a_server_that_asks_for_no_port_starts_with_none_and_says_nothing_of_one() {
    let harness = Harness::new();
    let place = Place::asking(&harness, &[("PORT", 4000..=4000)]);
    let started = place
        .servers(|servers| servers.start("web2", HeldPort::Refuse))
        .unwrap();
    assert_eq!(started.now.ports, []);
    assert!(!started.in_words().contains("address"));
    assert!(!harness.os.starts()[0].env.contains_key("PORT"));
}

#[test]
fn a_start_overtaken_by_another_never_takes_that_servers_own_port_for_a_foreign_one() {
    for held in [HeldPort::Refuse, HeldPort::Replace] {
        let harness = Harness::new();
        let place = Place::asking(&harness, &[("PORT", 4000..=4009)]);
        let other = place.at(&place.checkout);
        let overtaken = AtomicBool::new(false);
        let os = Arc::downgrade(&harness.os);
        harness.os.before_listening_is_read(move || {
            if !overtaken.swap(true, Ordering::SeqCst) {
                assert_eq!(other.web_ports(), [4000]);
                os.upgrade().unwrap().set_listening([(4000, program(9))]);
            }
        });
        let answered = place.try_web(held).unwrap();
        assert!(answered.already_running, "{answered:?}");
        assert_eq!(ports_of(&answered), [4000]);
        assert_eq!(harness.os.starts().len(), 1);
    }
}
