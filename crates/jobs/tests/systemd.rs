#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::Read;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jobs::{Basis, DEFAULT_MEMORY_SETTLE, Error, Job, Jobs, NoRoom, Policy, Request};
use machines::Machine as _;
use os::{JobName, Os, Systemd};
use store::Store;
use uuid::Uuid;

const GIB: u64 = 1 << 30;
const DEADLINE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(100);

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut bytes)
        .unwrap();
    bytes
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test of the real service manager stamps its jobs with the real time"
)]
fn now() -> Timestamp {
    Timestamp::now()
}

struct Machine {
    dir: tempfile::TempDir,
    os: Systemd,
    started: Vec<JobName>,
}

impl Machine {
    fn with_available(bytes: u64) -> Machine {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("jobs")).unwrap();
        let meminfo = dir.path().join("meminfo");
        std::fs::write(
            &meminfo,
            format!("MemTotal: 1 kB\nMemAvailable: {} kB\n", bytes / 1024),
        )
        .unwrap();
        let os = Systemd::new()
            .with_meminfo(&meminfo)
            .admitting_apart_in(dir.path());
        Machine {
            dir,
            os,
            started: Vec::new(),
        }
    }

    fn store(&self, name: &str) -> Store {
        Store::open(
            &self.dir.path().join(format!("{name}.db")),
            Uuid::from_bytes(random_bytes()),
        )
        .unwrap()
    }

    fn sleeper(&self, needed: u64) -> Request {
        Request {
            merge_check: false,
            sandbox: None,
            command: vec![String::from("sleep"), String::from("60")],
            dir: self.dir.path().to_path_buf(),
            env: BTreeMap::new(),
            output_dir: self.dir.path().join("jobs"),
            memory_max: None,
            memory_needed: Some(needed),
            slots: Vec::new(),
            stop_timeout: Duration::from_secs(2),
            time_limit: None,
            tag: None,
        }
    }

    fn launch(&mut self, store: &mut Store, request: &Request) -> Result<Job, Error> {
        let launched = Jobs::new(store, &self.os)
            .with_policy(Policy {
                memory_reserve: 0,
                ..Policy::default()
            })
            .launch(request, "test", now());
        if let Ok(job) = &launched {
            self.started.push(job.name.clone());
        }
        launched
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "a test waiting on the real service manager measures its deadline on the clock"
    )]
    fn until_ended(&self, store: &mut Store, job: &Job) {
        let started = Instant::now();
        loop {
            let seen = Jobs::new(store, &self.os).observe(job.id, now()).unwrap();
            if seen.state.is_final() {
                return;
            }
            assert!(
                started.elapsed() < DEADLINE,
                "{}: still {} after {DEADLINE:?}",
                job.name,
                seen.state
            );
            std::thread::sleep(POLL);
        }
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        for name in &self.started {
            let _ = self.os.stop(name);
            let _ = self.os.forget(name, None);
        }
    }
}

fn no_room(result: Result<Job, Error>) -> NoRoom {
    match result {
        Err(Error::NoRoom(no_room)) => *no_room,
        other => panic!("admitted, or refused for another reason: {other:?}"),
    }
}

#[test]
fn a_second_stores_job_waits_for_the_first_stores_settling_promise_on_the_same_machine() {
    let mut machine = Machine::with_available(3 * GIB);
    let mut first = machine.store("first");
    let mut second = machine.store("second");
    let sleeper = machine.sleeper(2 * GIB);
    let theirs = machine.launch(&mut first, &sleeper).unwrap();
    let refused = no_room(machine.launch(&mut second, &sleeper));
    let promise = refused
        .room
        .promised
        .iter()
        .find(|promise| promise.name == theirs.name)
        .unwrap_or_else(|| panic!("{} is not among {refused}", theirs.name));
    assert_eq!(promise.needed, 2 * GIB);
    assert_eq!(promise.ours, None);
    assert_eq!(
        promise.expected.basis,
        Basis::Settling {
            until: theirs.launched_at + DEFAULT_MEMORY_SETTLE
        },
        "the unit carries its launch time"
    );
    assert_eq!(
        promise.held_back,
        2 * GIB - promise.held.known().unwrap_or(0)
    );
    Jobs::new(&mut first, &machine.os)
        .stop(theirs.id, "test", "the room is wanted", now())
        .unwrap();
    machine.until_ended(&mut first, &theirs);
    let ours = machine.launch(&mut second, &sleeper).unwrap();
    let room = Jobs::new(&mut second, &machine.os).room(now()).unwrap();
    let promised: Vec<&JobName> = room.promised.iter().map(|promise| &promise.name).collect();
    assert!(promised.contains(&&ours.name), "{promised:?}");
    assert!(!promised.contains(&&theirs.name), "{promised:?}");
}

#[test]
fn a_heavy_slot_held_by_one_stores_job_is_full_for_another_store() {
    let mut machine = Machine::with_available(GIB);
    let mut first = machine.store("first");
    let mut second = machine.store("second");
    let heavy = Request {
        memory_needed: None,
        slots: vec![String::from("heavy")],
        ..machine.sleeper(0)
    };
    let policy = Policy {
        slots: BTreeMap::from([(String::from("heavy"), 1)]),
        ..Policy::default()
    };
    let theirs = Jobs::new(&mut first, &machine.os)
        .with_policy(policy.clone())
        .launch(&heavy, "test", now())
        .unwrap();
    machine.started.push(theirs.name.clone());
    let refused = no_room(
        Jobs::new(&mut second, &machine.os)
            .with_policy(policy)
            .launch(&heavy, "test", now()),
    );
    assert_eq!(
        refused.room.slot("heavy").held_by,
        vec![theirs.name.clone()]
    );
}

#[test]
fn a_job_admitted_in_another_folder_holds_no_slot_and_no_memory_here() {
    let mut elsewhere = Machine::with_available(3 * GIB);
    let mut here = Machine::with_available(3 * GIB);
    let mut theirs = elsewhere.store("theirs");
    let mut ours = here.store("ours");
    let policy = Policy {
        memory_reserve: 0,
        slots: BTreeMap::from([(String::from("heavy"), 1)]),
        ..Policy::default()
    };
    for (machine, store) in [(&mut elsewhere, &mut theirs), (&mut here, &mut ours)] {
        let heavy = Request {
            slots: vec![String::from("heavy")],
            ..machine.sleeper(2 * GIB)
        };
        let mut jobs = Jobs::new(store, &machine.os).with_policy(policy.clone());
        let job = jobs.launch(&heavy, "test", now()).unwrap();
        machine.started.push(job.name.clone());
        let room = jobs.room(now()).unwrap();
        let promised: Vec<&JobName> = room.promised.iter().map(|promise| &promise.name).collect();
        assert_eq!(promised, [&job.name]);
        assert_eq!(room.slot("heavy").held_by, [job.name]);
    }
}

#[test]
fn only_a_program_that_was_never_found_or_executed_is_named_missing() {
    let mut machine = Machine::with_available(64 * GIB);
    let mut store = machine.store("missing");
    let dir = machine.dir.path().to_path_buf();
    let write = |name: &str, text: &str, mode: u32| {
        let path = dir.join(name);
        os::write_program_with_mode(&path, text, mode).unwrap();
        path.display().to_string()
    };
    let not_executable = write("not-executable", "#!/bin/sh\n", 0o644);
    let no_interpreter = write("no-interpreter", "#!/no/such/interpreter\n", 0o755);
    let exits_127 = write("exits-127", "#!/bin/sh\nexit 127\n", 0o755);
    let exits_203 = write("exits-203", "#!/bin/sh\necho ran\nexit 203\n", 0o755);
    let gone = dir.join("gone").display().to_string();
    for (program, missing) in [
        (String::from("wf-no-such-program"), true),
        (gone, true),
        (not_executable, true),
        (no_interpreter, true),
        (exits_127, false),
        (exits_203, false),
    ] {
        let request = Request {
            command: vec![program.clone()],
            memory_needed: None,
            ..machine.sleeper(0)
        };
        let job = machine.launch(&mut store, &request).unwrap();
        machine.until_ended(&mut store, &job);
        let ended = jobs::load_job(store.sql().unwrap(), job.id).unwrap();
        assert_eq!(
            jobs::program_missing(store.sql().unwrap(), &ended).unwrap(),
            missing.then_some(program),
            "{:?}",
            ended.ending
        );
    }
}
