#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jobs::{Error, Job, Jobs, Policy, Request};
use machines::Machine as _;
use os::{JobName, Os, Supervised, Systemd};
use store::Store;
use uuid::Uuid;

pub const GIB: u64 = 1 << 30;
const DEADLINE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(100);

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut bytes)
        .unwrap();
    bytes
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test of a real job runner stamps its jobs with the real time"
)]
pub fn now() -> Timestamp {
    Timestamp::now()
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on a real process measures its deadline on the clock"
)]
pub fn until_there(file: &Path) -> String {
    let started = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(file) {
            return text;
        }
        assert!(
            started.elapsed() < DEADLINE,
            "{} never written",
            file.display()
        );
        std::thread::sleep(POLL);
    }
}

pub trait Runner: Os {
    fn apart_in(dir: &Path) -> Self;
}

impl Runner for Systemd {
    fn apart_in(dir: &Path) -> Systemd {
        Systemd::new()
            .with_meminfo(dir.join(os::MEMINFO_IN_ITS_FOLDER))
            .admitting_apart_in(dir)
    }
}

impl Runner for Supervised {
    fn apart_in(dir: &Path) -> Supervised {
        Supervised::new()
            .by_the_program(env!("CARGO_BIN_EXE_supervise-job-of-jobs"))
            .admitting_apart_in(dir)
    }
}

pub fn store_in(dir: &Path, name: &str) -> Store {
    Store::open(
        &dir.join(format!("{name}.db")),
        Uuid::from_bytes(random_bytes()),
    )
    .unwrap()
}

pub fn sleeper_in(dir: &Path, needed: u64) -> Request {
    Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("sleep"), String::from("60")],
        dir: dir.to_path_buf(),
        env: BTreeMap::new(),
        output_dir: dir.join("jobs"),
        memory_max: None,
        memory_needed: Some(needed),
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(2),
        time_limit: None,
        tag: None,
    }
}

pub struct Machine<R: Runner> {
    pub dir: tempfile::TempDir,
    pub os: R,
    pub started: Vec<JobName>,
}

impl<R: Runner> Machine<R> {
    pub fn with_available(bytes: u64) -> Machine<R> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("jobs")).unwrap();
        let meminfo = dir.path().join(os::MEMINFO_IN_ITS_FOLDER);
        std::fs::write(
            &meminfo,
            format!("MemTotal: 1 kB\nMemAvailable: {} kB\n", bytes / 1024),
        )
        .unwrap();
        Machine {
            os: R::apart_in(dir.path()),
            dir,
            started: Vec::new(),
        }
    }

    pub fn store(&self, name: &str) -> Store {
        store_in(self.dir.path(), name)
    }

    pub fn sleeper(&self, needed: u64) -> Request {
        sleeper_in(self.dir.path(), needed)
    }

    pub fn launch(&mut self, store: &mut Store, request: &Request) -> Result<Job, Error> {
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
        reason = "a test waiting on a real job runner measures its deadline on the clock"
    )]
    pub fn until_ended(&self, store: &mut Store, job: &Job) {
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

impl<R: Runner> Drop for Machine<R> {
    fn drop(&mut self) {
        for name in &self.started {
            let _ = self.os.stop(name);
            let _ = self.os.forget(name, None);
        }
    }
}
