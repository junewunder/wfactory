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
    Clock, DevServer, DevServers, Error, HeldPort, HowItWent, ReadyWhen, ServerReadiness,
    StartedDevServer, StopAsked, VirtualClock, WaitsForTheEnd,
};
use machines::job::State;
use os::{End, How, Observed, PortHolder};
use store::Store;
use support::{Harness, captured, git};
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

struct Trees {
    harness: Harness,
    folder: tempfile::TempDir,
    main: Place,
}

impl Trees {
    fn of_three_with_a_server_each() -> Trees {
        let harness = Harness::new();
        let main = Place::of(&harness);
        let trees = Trees {
            harness,
            folder: tempfile::tempdir().unwrap(),
            main,
        };
        trees.main.start("web");
        for name in ["a", "b"] {
            let path = trees.path(name).display().to_string();
            git(
                &trees.main.checkout,
                &["worktree", "add", "-q", "-b", name, &path],
            );
            trees.at(name).start("web");
        }
        trees.harness.os.on_stop(|_| Some(Observed::Absent));
        trees
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().canonicalize().unwrap().join(name)
    }

    fn at(&self, name: &str) -> Place {
        self.main.at(&self.path(name))
    }

    fn remove(&self, name: &str) {
        let path = self.path(name).display().to_string();
        git(
            &self.main.checkout,
            &["worktree", "remove", "--force", &path],
        );
    }
}

impl Place {
    fn listed(&self) -> Vec<(PathBuf, Option<String>, bool)> {
        self.servers(|servers| servers.list_of_every_checkout())
            .unwrap()
            .into_iter()
            .map(|listed| (listed.checkout, listed.branch, listed.this_checkout))
            .collect()
    }

    fn stop_the_gone(&self) -> Vec<StopAsked> {
        self.servers(|servers| servers.stop_those_of_gone_checkouts(WaitsForTheEnd::Yes))
            .unwrap()
    }
}

#[test]
fn the_list_from_any_work_tree_has_the_server_of_each_with_its_branch_memory_and_log() {
    let trees = Trees::of_three_with_a_server_each();
    let main = trees.main.checkout.canonicalize().unwrap();
    let started = trees.harness.os.starts();
    trees
        .harness
        .os
        .set_held(&started[1].name, os::Memory::Known { bytes: 7 << 20 });
    std::fs::write(&started[1].output, "listening\n").unwrap();
    for from in [trees.main.at(&main), trees.at("a"), trees.at("b")] {
        let mut listed = from.listed();
        listed.sort();
        let here = from.checkout.clone();
        let mut expected = vec![
            (main.clone(), Some(String::from("main")), main == here),
            (
                trees.path("a"),
                Some(String::from("a")),
                trees.path("a") == here,
            ),
            (
                trees.path("b"),
                Some(String::from("b")),
                trees.path("b") == here,
            ),
        ];
        expected.sort();
        assert_eq!(listed, expected);
    }
    let listed = trees
        .main
        .servers(|servers| servers.list_of_every_checkout())
        .unwrap();
    let of = |checkout: &Path| {
        listed
            .iter()
            .find(|listed| listed.checkout == checkout)
            .unwrap()
    };
    let a = of(&trees.path("a"));
    assert_eq!(a.memory_in_use, os::Memory::Known { bytes: 7 << 20 });
    assert!(a.log_last_grew.is_some());
    assert_eq!(of(&main).log_last_grew, None);

    let stopped = trees
        .main
        .servers(|servers| servers.stop_in("web", &trees.path("a")))
        .unwrap();
    assert!(stopped.was_running && stopped.now.has_ended());
    assert_eq!(trees.main.listed().len(), 2);
    let refused = trees
        .main
        .servers(|servers| servers.stop_in("web", &trees.path("a")))
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains(&format!("web of {}", trees.path("b").display())),
        "{refused}"
    );
}

#[test]
fn a_server_is_stopped_once_git_removed_its_work_tree_and_those_of_the_rest_run_on() {
    let trees = Trees::of_three_with_a_server_each();
    assert_eq!(trees.main.stop_the_gone(), []);
    trees.remove("a");
    let gone = trees.at("b").stop_the_gone();
    assert_eq!(gone.len(), 1, "{gone:?}");
    assert_eq!(gone[0].checkout, trees.path("a"));
    assert_eq!(gone[0].how, HowItWent::Stopped);
    assert_eq!(trees.main.stop_the_gone(), []);
    assert_eq!(trees.main.state("web"), Some(State::Running));
    assert_eq!(trees.at("b").state("web"), Some(State::Running));
}

#[test]
fn a_checkout_that_is_missing_while_git_lists_it_is_not_gone() {
    let trees = Trees::of_three_with_a_server_each();
    let away = trees.path("unmounted");
    std::fs::rename(trees.path("a"), &away).unwrap();
    assert_eq!(trees.main.stop_the_gone(), []);
    assert_eq!(trees.main.listed().len(), 3);
    std::fs::rename(&away, trees.path("a")).unwrap();
    assert_eq!(trees.at("a").state("web"), Some(State::Running));
}

#[test]
fn a_folder_that_is_there_is_not_gone_though_git_lists_no_work_tree_in_it() {
    let trees = Trees::of_three_with_a_server_each();
    trees.remove("a");
    std::fs::create_dir(trees.path("a")).unwrap();
    assert_eq!(trees.main.stop_the_gone(), []);
    assert_eq!(trees.main.listed().len(), 3);
}

#[test]
fn stopping_the_others_leaves_this_checkouts_server_running() {
    let trees = Trees::of_three_with_a_server_each();
    let stopped = trees
        .at("b")
        .servers(|servers| servers.stop_all_but_this_checkouts())
        .unwrap();
    assert_eq!(stopped.len(), 2);
    assert!(stopped.iter().all(StopAsked::has_ended), "{stopped:?}");
    assert_eq!(
        trees.main.listed(),
        [(trees.path("b"), Some(String::from("b")), false)]
    );
}

fn transitions_logged_by(work: impl FnOnce()) -> Vec<(String, String, String)> {
    let ((), capture) = captured(work);
    let mut logged: Vec<_> = capture
        .named("transition")
        .into_iter()
        .map(|mut fields| {
            assert_eq!(fields["span.server"], "web");
            assert_eq!(fields["span.action"], "stop");
            (
                fields.remove("span.checkout").unwrap(),
                fields.remove("to").unwrap(),
                fields.remove("note").unwrap_or_default(),
            )
        })
        .collect();
    logged.sort();
    logged
}

#[test]
fn each_stop_is_logged_under_the_checkout_of_the_server_that_is_stopped() {
    let trees = Trees::of_three_with_a_server_each();
    let main = trees.main.checkout.canonicalize().unwrap();
    let both_steps_name = |logged: &[(String, String, String)], stopped: &Path| {
        let stopped = stopped.display().to_string();
        let of_it: Vec<_> = logged.iter().filter(|(of, ..)| *of == stopped).collect();
        let to: Vec<&str> = of_it.iter().map(|(_, to, _)| to.as_str()).collect();
        assert_eq!(to, ["stopped", "stopping"], "{logged:?}");
        assert!(
            of_it[1].2.contains(&format!("web of {stopped}")),
            "{logged:?}"
        );
    };

    let one = transitions_logged_by(|| {
        trees
            .main
            .servers(|servers| servers.stop_in("web", &trees.path("a")))
            .unwrap();
    });
    assert_eq!(one.len(), 2, "{one:?}");
    both_steps_name(&one, &trees.path("a"));

    trees.at("a").start("web");
    let others = transitions_logged_by(|| {
        trees
            .at("b")
            .servers(|servers| servers.stop_all_but_this_checkouts())
            .unwrap();
    });
    assert_eq!(others.len(), 4, "{others:?}");
    both_steps_name(&others, &trees.path("a"));
    both_steps_name(&others, &main);
}

#[test]
fn the_servers_of_another_repositorys_factory_are_neither_listed_nor_touched() {
    let ours = Trees::of_three_with_a_server_each();
    let theirs = Harness::new();
    let mut other = Place::of(&theirs);
    other.os = ours.harness.os.clone();
    other.start("web");
    assert_eq!(ours.main.listed().len(), 3);
    assert_eq!(other.listed().len(), 1);
    let stopped = ours
        .main
        .servers(|servers| servers.stop_all_but_this_checkouts())
        .unwrap();
    assert_eq!(stopped.len(), 2);
    ours.remove("a");
    assert_eq!(other.stop_the_gone(), []);
    assert_eq!(other.state("web"), Some(State::Running));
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
