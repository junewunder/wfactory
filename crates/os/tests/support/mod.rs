#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use os::{End, JobName, JobSpec, Observed, Os, Supervised, Systemd};

pub const DEADLINE: Duration = Duration::from_secs(15);
pub const POLL: Duration = Duration::from_millis(100);

pub fn random_hex() -> String {
    let mut bytes = [0u8; 4];
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut bytes)
        .unwrap();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub trait Runner: Os + Clone + Send {
    fn apart_in(dir: &Path) -> Self;
}

impl Runner for Systemd {
    fn apart_in(dir: &Path) -> Systemd {
        Systemd::new().admitting_apart_in(dir)
    }
}

impl Runner for Supervised {
    fn apart_in(dir: &Path) -> Supervised {
        Supervised::new()
            .by_the_program(env!("CARGO_BIN_EXE_supervise-job"))
            .admitting_apart_in(dir)
    }
}

pub struct Unit<R: Runner> {
    pub os: R,
    pub name: JobName,
    pub dir: tempfile::TempDir,
}

impl<R: Runner> Unit<R> {
    pub fn new(what: &str) -> Unit<R> {
        Unit::named(format!("wf-test-{}-{what}", random_hex()))
    }

    pub fn named(name: String) -> Unit<R> {
        let dir = tempfile::tempdir().unwrap();
        Unit {
            os: R::apart_in(dir.path()),
            name: JobName::new(name).unwrap(),
            dir,
        }
    }

    pub fn beside(&self, name: String) -> Unit<R> {
        let mut unit = Unit::named(name);
        unit.os = self.os.clone();
        unit
    }

    pub fn spec(&self, command: &[&str]) -> JobSpec {
        JobSpec {
            slot_use: Default::default(),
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
            keeps_awake: false,
            slots: Vec::new(),
            stop_timeout: Duration::from_secs(5),
            time_limit: None,
        }
    }

    pub fn output(&self) -> std::path::PathBuf {
        self.dir.path().join("job.out")
    }

    pub fn start(&self, command: &[&str]) {
        self.os.start(&self.spec(command)).unwrap();
    }

    pub fn observe(&self) -> Observed {
        self.os.observe(&self.name)
    }

    pub fn until(&self, wanted: impl Fn(&Observed) -> bool) -> Observed {
        until(&self.os, &self.name, wanted)
    }

    pub fn ended(&self) -> End {
        match self.until(|seen| matches!(seen, Observed::Ended(_))) {
            Observed::Ended(end) => end,
            other => panic!("{}: not ended: {other:?}", self.name),
        }
    }
}

impl<R: Runner> Drop for Unit<R> {
    fn drop(&mut self) {
        let _ = self.os.stop(&self.name);
        let _ = self.os.forget(&self.name, None);
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on the real job runner measures its deadline on the clock"
)]
pub fn until(os: &dyn Os, name: &JobName, wanted: impl Fn(&Observed) -> bool) -> Observed {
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

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on a real process measures its deadline on the clock"
)]
pub fn until_output<R: Runner>(unit: &Unit<R>, wanted: &str) {
    let started = Instant::now();
    while !std::fs::read_to_string(unit.output())
        .unwrap_or_default()
        .contains(wanted)
    {
        assert!(started.elapsed() < DEADLINE, "{wanted} never written");
        std::thread::sleep(POLL);
    }
}
