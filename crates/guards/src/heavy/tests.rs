use std::collections::BTreeMap;
use std::path::Path;

use jiff::Timestamp;
use jobs::{Jobs, Request};
use os::{End, How, Memory, Observed};
use store::Store;
use test_services::Scripted;
use wf::report::shell::{Ran, everything_ran_from};

use super::job_line::behind_the_job_line;
use super::known::{Known, weighed};

const GIB: u64 = 1 << 30;
const MACHINE: u64 = 32 * GIB;
const LISTED: [&str; 2] = ["cargo build", "cargo test"];
const LINE: &str = "wf job run --";

struct Machine {
    dir: tempfile::TempDir,
    os: Scripted,
    store: Store,
    now: i64,
}

impl Machine {
    fn new() -> Machine {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(wf::DATABASE_FILE), uuid::Uuid::now_v7()).unwrap();
        let os = Scripted::new();
        os.set_available(Memory::Known { bytes: 640 * GIB });
        Machine {
            dir,
            os,
            store,
            now: 0,
        }
    }

    fn ran(&mut self, command: &[&str], peak: u64) {
        let at = |second| Timestamp::from_second(second).unwrap();
        let request = Request {
            sandbox: None,
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            dir: self.dir.path().to_path_buf(),
            env: BTreeMap::new(),
            output_dir: self.dir.path().to_path_buf(),
            memory_max: None,
            memory_needed: Some(GIB),
            slots: Vec::new(),
            merge_check: false,
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: None,
            tag: None,
        };
        self.now += 1000;
        let mut jobs = Jobs::new(&mut self.store, &self.os);
        let job = jobs.launch(&request, "test", at(self.now)).unwrap();
        self.now += 100;
        self.os.set(
            &job.name,
            Observed::Ended(End {
                how: How::Exited { code: 0 },
                ended_at: Some(at(self.now)),
                memory_peak: Some(peak),
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            }),
        );
        jobs.observe(job.id, at(self.now)).unwrap();
    }

    fn heavy(&self, command: &str) -> Vec<String> {
        let ran = ran_by(command);
        let known = Known::in_state(self.dir.path(), Some(MACHINE)).unwrap();
        weighed(&ran, &LISTED, &known)
            .unwrap()
            .iter()
            .map(|heavy| super::as_typed(heavy.ran))
            .collect()
    }
}

fn ran_by(command: &str) -> Vec<Ran> {
    everything_ran_from(command, Path::new("/"))
        .into_iter()
        .map(|found| found.ran)
        .collect()
}

#[test]
fn a_command_whose_earlier_runs_peaked_high_is_heavy_and_one_that_never_ran_is_not() {
    let mut machine = Machine::new();
    assert_eq!(machine.heavy("make sim"), [""; 0]);
    for _ in 0..3 {
        machine.ran(&["make", "sim"], 5 * GIB);
    }
    for command in ["make sim", "cd a && make sim 2>&1 | tail", "nice make sim"] {
        assert_eq!(machine.heavy(command), ["make sim"], "{command}");
    }
    for command in ["make", "make sim-fast", "make sim --help", "echo make sim"] {
        assert_eq!(machine.heavy(command), [""; 0], "{command}");
    }
    for _ in 0..5 {
        machine.ran(&["make", "sim"], GIB);
    }
    assert_eq!(machine.heavy("make sim"), [""; 0]);
}

#[test]
fn a_listed_command_is_heavy_until_its_own_runs_stay_below_the_share() {
    let mut machine = Machine::new();
    machine.ran(&["cargo", "test"], 9 * GIB);
    let small = "cargo test one_small_test";
    assert_eq!(machine.heavy(small), [small]);
    machine.ran(&["cargo", "test", "one_small_test"], GIB);
    assert_eq!(machine.heavy(small), [""; 0]);
    assert_eq!(machine.heavy("cargo test one_small_test | tail"), [""; 0]);
    assert_eq!(machine.heavy("cargo test"), ["cargo test"]);

    for listed in [
        "cargo +nightly build",
        "cargo --config a.toml --locked build",
        "/usr/bin/cargo build -p a",
    ] {
        assert_eq!(machine.heavy(listed).len(), 1, "{listed}");
    }
    for other in [
        "cargo --version",
        "cargo build --help",
        "cargo help build",
        "cargo run -- build",
        "cargo add test",
    ] {
        assert_eq!(machine.heavy(other), [""; 0], "{other}");
    }
}

#[test]
fn a_run_behind_the_job_line_with_its_pipes_counts_as_a_run_of_the_command_in_it() {
    let mut machine = Machine::new();
    let shell = |script| ["/bin/bash", "-c", script];
    machine.ran(&shell("cd a && cargo test one 2>&1 | tail -3"), GIB);
    assert_eq!(machine.heavy("cargo test one"), [""; 0]);
    machine.ran(&shell("cd a && make sim | tail -3"), 9 * GIB);
    assert_eq!(machine.heavy("make sim"), ["make sim"]);

    machine.ran(&shell("make small && make large"), 9 * GIB);
    assert_eq!(machine.heavy("make small"), [""; 0]);
    assert_eq!(machine.heavy("make small && make large").len(), 2);
}

#[test]
fn the_line_offered_keeps_the_pipes_the_folder_and_what_goes_to_the_background() {
    for (command, offered) in [
        ("make sim", "make sim"),
        (
            "cd a && cargo build --release 2>&1 | tail -3",
            "/bin/zsh -c 'cd a && cargo build --release 2>&1 | tail -3'",
        ),
        ("make 'a b'", r"/bin/zsh -c 'make '\''a b'\'''"),
        (
            "RUSTFLAGS=-g cargo build",
            "/bin/zsh -c 'RUSTFLAGS=-g cargo build'",
        ),
        ("cargo build &> log &", "/bin/zsh -c 'cargo build &> log' &"),
        (
            "cargo build >log 2>&1 & echo began",
            "/bin/zsh -c 'cargo build >log 2>&1 & echo began\nwait'",
        ),
        (
            "./server & cargo test 'a & b'",
            r"/bin/zsh -c './server & cargo test '\''a & b'\'''",
        ),
    ] {
        let ran = ran_by(command);
        let heavy: Vec<&Ran> = ran
            .iter()
            .filter(|ran| ["cargo", "make"].contains(&ran.program.as_str()))
            .collect();
        assert_eq!(
            behind_the_job_line(LINE, command, &heavy, "/bin/zsh"),
            format!("{LINE} {offered}")
        );
    }
    let fish = behind_the_job_line(LINE, "make sim | tail", &[], "/usr/bin/fish");
    assert_eq!(fish, format!("{LINE} bash -c 'make sim | tail'"));
}
