use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use jiff::Timestamp;
use jobs::{Jobs, Request};
use os::{End, How, Memory, Observed};
use store::Store;
use test_services::{MadeOnce, Scripted};
use wf::report::shell::{Ran, everything_ran_from};

use super::job_line::behind_the_job_line;
use super::known::{Known, Weighed, weighed};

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
        static MADE: MadeOnce = MadeOnce::new();
        let opens_in = |folder: &Path| {
            Store::open(&folder.join(wf::DATABASE_FILE), uuid::Uuid::now_v7()).unwrap()
        };
        MADE.put_in(dir.path(), |folder| drop(opens_in(folder)))
            .unwrap();
        let store = opens_in(dir.path());
        let os = Scripted::new();
        os.set_available(Memory::Known { bytes: 640 * GIB });
        Machine {
            dir,
            os,
            store,
            now: 0,
        }
    }

    fn ran(&mut self, command: &[&str], held: u64) {
        self.ran_and_ended(command, How::Exited { code: 0 }, Some(held), held);
    }

    fn ran_and_ended(&mut self, command: &[&str], how: How, held: Option<u64>, with_files: u64) {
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
        if let Some(held) = held {
            self.os.set_peak(&job.name, held);
        }
        self.os.set(
            &job.name,
            Observed::Ended(End {
                how,
                ended_at: Some(at(self.now)),
                memory_peak: Some(with_files),
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            }),
        );
        let ended = jobs.observe(job.id, at(self.now)).unwrap().ending.unwrap();
        assert_eq!(ended.memory_held_peak, held);
        assert_eq!(ended.memory_peak, Some(with_files));
    }

    fn weighed<T>(&self, command: &str, tell: impl Fn(&Weighed<'_>) -> T) -> Vec<T> {
        let ran = ran_by(command);
        let known = Known::in_state(self.dir.path(), Some(MACHINE)).unwrap();
        let heavy = weighed(&ran, &LISTED, &known).unwrap();
        heavy.iter().map(tell).collect()
    }

    fn heavy(&self, command: &str) -> Vec<String> {
        self.weighed(command, |heavy| super::as_typed(heavy.ran))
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
    machine.ran(&shell("cd a && cargo test one > log 2>&1"), GIB);
    assert_eq!(machine.heavy("cargo test one | tail -3"), [""; 0]);
    machine.ran(&shell("cd a && make sim | tail -3"), 9 * GIB);
    assert_eq!(machine.heavy("make sim"), ["make sim"]);

    machine.ran(&shell("make small && make large"), 9 * GIB);
    assert_eq!(machine.heavy("make small"), [""; 0]);
    assert_eq!(machine.heavy("make small && make large").len(), 2);
}

#[test]
fn a_state_database_another_process_still_makes_knows_no_runs_and_breaks_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(wf::DATABASE_FILE), "").unwrap();
    let known = Known::in_state(dir.path(), Some(MACHINE)).unwrap();
    let ran = ran_by("make sim && cargo build");
    let heavy = weighed(&ran, &LISTED, &known).unwrap();
    let names: Vec<String> = heavy
        .iter()
        .map(|heavy| super::as_typed(heavy.ran))
        .collect();
    assert_eq!(names, ["cargo build"]);
}

#[test]
fn an_older_store_knows_no_runs_until_its_owner_has_upgraded_it() {
    for last in ["run_environment", "opened_session"] {
        let mut machine = Machine::new();
        machine.ran(&["make", "sim"], 9 * GIB);
        machine.ran(&["cargo", "build"], GIB);
        let command = "make sim && cargo build";
        assert_eq!(machine.heavy(command), ["make sim"], "{last}");

        let database = machine.dir.path().join(wf::DATABASE_FILE);
        let id = machine.store.id();
        store::rewrite_as_of(&database, last).unwrap();
        let older = store::identify(&database).unwrap().schema;
        assert_eq!(older, store::schema_with(last).unwrap());
        assert_eq!(machine.heavy(command), ["cargo build"], "{last}");
        assert_eq!(store::identify(&database).unwrap().schema, older);

        let upgraded = Store::open_to_move_the_run(&database, id, &mut |_| {
            assert_eq!(machine.heavy(command), ["cargo build"], "{last}");
            Ok(())
        });
        assert!(upgraded.unwrap().migrated_on_open());
        assert_eq!(machine.heavy(command), ["make sim"], "{last}");
    }
}

#[test]
fn a_store_of_a_newer_build_or_one_being_moved_back_is_a_fault_that_is_told() {
    for found in [store::SCHEMA_VERSION + 1, -store::SCHEMA_VERSION] {
        let machine = Machine::new();
        let sql = machine.store.sql().unwrap();
        sql.pragma_update(None, "user_version", found).unwrap();
        let fault = Known::in_state(machine.dir.path(), Some(MACHINE))
            .err()
            .unwrap();
        assert!(
            matches!(
                fault.downcast_ref(),
                Some(store::Error::Moved(moved)) if moved.found == found
            ),
            "{fault:#}"
        );
    }
}

#[test]
fn only_a_run_known_to_have_succeeded_shows_that_a_command_is_light() {
    let mut machine = Machine::new();
    let build = ["cargo", "build"];
    for how in [
        How::Exited { code: 101 },
        How::Signaled { signal: 15 },
        How::OutOfMemory,
    ] {
        machine.ran_and_ended(&build, how, Some(GIB / 4), GIB / 4);
        assert_eq!(machine.heavy("cargo build"), ["cargo build"]);
    }
    for hides_the_failure in ["cargo build 2>&1 | tail -3", "cargo build; echo done"] {
        machine.ran(&["bash", "-c", hides_the_failure], GIB / 4);
        assert_eq!(machine.heavy("cargo build"), ["cargo build"]);
    }
    machine.ran(&build, GIB / 4);
    assert_eq!(machine.heavy("cargo build"), [""; 0]);
}

#[test]
fn a_high_peak_counts_however_the_run_ended() {
    for how in [How::Exited { code: 2 }, How::OutOfMemory] {
        let mut machine = Machine::new();
        machine.ran_and_ended(&["make", "sim"], how, Some(9 * GIB), 9 * GIB);
        assert_eq!(machine.heavy("make sim"), ["make sim"]);
    }
}

#[test]
fn a_peak_that_counts_files_is_used_only_when_no_run_has_a_held_one_and_is_told_as_such() {
    let mut machine = Machine::new();
    let small = ["cargo", "test", "one_small_test"];
    let passed = How::Exited { code: 0 };
    machine.ran_and_ended(&small, passed, None, 6 * GIB);
    let reasons = machine.weighed("cargo test one_small_test", super::reason);
    let [reason] = reasons.as_slice() else {
        panic!("{reasons:?}");
    };
    assert!(
        reason.contains("it reached 6.0 GiB in an earlier run, counting the files it read"),
        "{reason}"
    );
    for _ in 0..4 {
        machine.ran_and_ended(&small, passed, Some(GIB), 6 * GIB);
    }
    assert_eq!(machine.heavy("cargo test one_small_test"), [""; 0]);
    machine.ran_and_ended(&small, passed, None, 6 * GIB);
    assert_eq!(machine.heavy("cargo test one_small_test"), [""; 0]);
}

#[test]
fn runs_are_remembered_however_many_other_jobs_name_the_program_since() {
    let mut machine = Machine::new();
    for _ in 0..3 {
        machine.ran(&["cargo", "bench"], 9 * GIB);
    }
    machine.ran(&["cargo", "test", "one_small_test"], GIB);
    for nth in 0..210 {
        machine.ran(&["cargo", "run", &nth.to_string()], GIB);
    }
    assert_eq!(machine.heavy("cargo bench"), ["cargo bench"]);
    assert_eq!(machine.heavy("cargo test one_small_test"), [""; 0]);
    assert_eq!(
        machine.heavy("cargo test one_small_test && cargo bench"),
        ["cargo bench"]
    );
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
            "cargo build; ./server & curl localhost",
            "/bin/zsh -c 'cargo build; ./server & curl localhost'",
        ),
        (
            "cargo build && ./server &",
            "/bin/zsh -c 'cargo build && ./server' &",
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
            Some(format!("{LINE} {offered}")),
            "{command}"
        );
    }
    let fish = behind_the_job_line(LINE, "make sim | tail", &[], "/usr/bin/fish");
    assert_eq!(fish, Some(format!("{LINE} bash -c 'make sim | tail'")));
}

#[test]
fn the_line_offered_waits_for_heavy_work_in_the_background() {
    for command in [
        "cargo build >log 2>&1 & echo began",
        "cargo build --release && echo built & echo began",
        "(cargo build; echo done) & echo began",
        "{ cargo build; echo done; } & echo began",
        "for a in 1 2; do cargo build; done & echo began",
        "cargo build &&\necho built & echo began",
    ] {
        let ran = ran_by(command);
        let heavy: Vec<&Ran> = ran.iter().filter(|ran| ran.program == "cargo").collect();
        assert_eq!(
            behind_the_job_line(LINE, command, &heavy, "/bin/zsh"),
            Some(format!(
                "{LINE} /bin/zsh -c '{command}\nwf_code=$?; wait; exit \"$wf_code\"'"
            )),
            "{command}"
        );
    }
}

#[test]
fn waiting_for_background_work_keeps_the_foreground_exit_code() {
    for (command, code) in [("true & (exit 101)", 101), ("false & true", 0)] {
        let ran = ran_by(command);
        let offered = behind_the_job_line("exec", command, &[&ran[0]], "bash").unwrap();
        let status = Command::new("sh").args(["-c", &offered]).status().unwrap();
        assert_eq!(status.code(), Some(code), "{offered}");
    }
}

#[test]
fn no_whole_line_is_offered_where_its_job_would_cut_the_heavy_part_short_or_never_end() {
    for command in [
        "cargo build && ./server & curl localhost",
        "(cargo build; ./server) & curl localhost",
        "bash -c 'cargo build && ./server' & curl localhost",
        "./server & cargo build & echo began",
        "cargo build && tail -f log & echo began",
        "while true; do cargo build; done & echo began",
        "(cargo build & echo began)",
        "cargo build & disown",
    ] {
        let ran = ran_by(command);
        let heavy: Vec<&Ran> = ran.iter().filter(|ran| ran.program == "cargo").collect();
        assert_eq!(heavy.len(), 1, "{command}");
        assert_eq!(
            behind_the_job_line(LINE, command, &heavy, "/bin/zsh"),
            None,
            "{command}"
        );
    }
}
