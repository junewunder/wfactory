use std::collections::BTreeMap;

use jiff::Timestamp;
use jobs::{Jobs, Request};
use os::{How, InUse, Memory, Observed};
use serde_json::{Value, json};
use store::Store;
use test_services::Scripted;

use super::{COMMANDS_SHOWN, Earlier, RUNS_SHOWN};
use crate::output::Render;

const MINUTE: i64 = 60;
const MIB: u64 = 1 << 20;
const GOOD: How = How::Exited { code: 0 };

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

fn words(command: &[&str]) -> Vec<String> {
    command.iter().map(|word| String::from(*word)).collect()
}

struct Fixture {
    dir: tempfile::TempDir,
    os: Scripted,
    store: Store,
    now: i64,
}

impl Fixture {
    fn new() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let os = Scripted::new();
        os.set_available(Memory::Known { bytes: 64 << 30 });
        Fixture {
            dir,
            os,
            store,
            now: 0,
        }
    }

    fn starts(&mut self, command: &[&str], cap: Option<u64>) -> jobs::Job {
        let request = Request {
            sandbox: None,
            command: words(command),
            dir: self.dir.path().to_path_buf(),
            env: BTreeMap::new(),
            output_dir: self.dir.path().to_path_buf(),
            memory_max: cap,
            memory_needed: Some(64 * MIB),
            slots: Vec::new(),
            merge_check: false,
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: None,
            tag: None,
        };
        self.now += 10 * MINUTE;
        Jobs::new(&mut self.store, &self.os)
            .launch(&request, "test", at(self.now))
            .unwrap()
    }

    fn ran(&mut self, command: &[&str], seconds: i64, how: How, peak: u64, cap: Option<u64>) {
        let job = self.starts(command, cap);
        let ends = self.now + seconds;
        self.os.set(
            &job.name,
            Observed::Ended(os::End {
                how,
                ended_at: Some(at(ends)),
                memory_peak: Some(peak),
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            }),
        );
        Jobs::new(&mut self.store, &self.os)
            .observe(job.id, at(ends))
            .unwrap();
        self.now = ends;
    }

    fn ran_read_closely(&mut self, command: &[&str], held: u64, with_files: u64) {
        let job = self.starts(command, None);
        self.os.set(
            &job.name,
            Observed::Running {
                pid: 7,
                memory_in_use: Some(InUse {
                    with_files,
                    held: Some(held),
                }),
            },
        );
        Jobs::new(&mut self.store, &self.os)
            .observe(job.id, at(self.now))
            .unwrap();
        self.os.set(
            &job.name,
            Observed::Ended(os::End {
                how: GOOD,
                ended_at: Some(at(self.now + 5)),
                memory_peak: Some(with_files),
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            }),
        );
        Jobs::new(&mut self.store, &self.os)
            .observe(job.id, at(self.now + 5))
            .unwrap();
    }

    fn earlier(&mut self, command: &[&str]) -> (String, Value) {
        let now = at(self.now + MINUTE);
        let jobs = Jobs::new(&mut self.store, &self.os);
        let earlier = Earlier::read(&jobs, &words(command), now).unwrap();
        (earlier.human(), serde_json::to_value(&earlier).unwrap())
    }
}

fn cells(line: &str) -> Vec<&str> {
    line.split("  ")
        .map(str::trim)
        .filter(|cell| !cell.is_empty())
        .collect()
}

#[test]
fn a_commands_runs_are_shown_newest_first_and_counted_at_what_the_next_start_uses() {
    let mut fixture = Fixture::new();
    let make = ["make", "check"];
    fixture.ran(&make, 2 * MINUTE, GOOD, 300 * MIB, None);
    fixture.ran(&make, MINUTE, How::Exited { code: 2 }, 700 * MIB, None);
    fixture.ran(&make, 3 * MINUTE, GOOD, 500 * MIB, Some(900 * MIB));

    let (text, json) = fixture.earlier(&make);
    let lines: Vec<&str> = text.lines().collect();
    let started = |second: i64| crate::up::local_time(at(second));
    assert_eq!(
        cells(lines[1]),
        [
            "3",
            &started(33 * MINUTE),
            "3m",
            "exit code 0",
            "-",
            "500 MiB",
            "64 MiB, cap 900 MiB"
        ]
    );
    assert_eq!(
        cells(lines[2])[3..],
        ["exit code 2", "-", "700 MiB", "64 MiB"]
    );
    assert_eq!(cells(lines[3])[2], "2m");
    assert!(
        text.contains("would count it at 700 MiB, whatever need it names: "),
        "{text}"
    );
    assert!(text.ends_with("\ntaken from jobs 3, 2, 1"), "{text}");
    assert!(!text.contains("at least:"), "{text}");
    assert_eq!(json["latest_runs"][0]["ran_for"], "PT3M");

    fixture.starts(&make, None);
    let used = fixture.os.starts().pop().unwrap().memory_earlier_peak;
    assert_eq!(json["counted_at"]["size"], json!(used.unwrap().bytes));
}

#[test]
fn a_run_killed_at_its_cap_is_marked_wherever_its_peak_or_the_count_taken_from_it_stands() {
    let mut fixture = Fixture::new();
    let link = ["link", "all"];
    fixture.ran(&link, MINUTE, GOOD, 100 * MIB, None);
    fixture.ran(&link, 5, How::OutOfMemory, 512 * MIB, Some(512 * MIB));

    let (text, json) = fixture.earlier(&link);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        cells(lines[1])[3..],
        [
            "out of memory",
            "-",
            "at least 512 MiB",
            "64 MiB, cap 512 MiB"
        ]
    );
    assert_eq!(cells(lines[2])[5], "100 MiB");
    assert!(text.contains("\nat least: the run was killed"), "{text}");
    assert!(
        text.ends_with("; job 2 ran out of memory, so the command may need more than that"),
        "{text}"
    );
    let marks = |at: usize| json["latest_runs"][at]["peak_with_files"].clone();
    assert_eq!(marks(0)["real_need_is_higher"], true);
    assert_eq!(marks(1)["real_need_is_higher"], false);

    let (text, _) = fixture.earlier(&["link"]);
    assert!(text.contains("  at least 512 MiB  "), "{text}");
    assert!(text.contains("\nat least: the run was killed"), "{text}");
}

#[test]
fn a_killed_run_left_out_of_the_count_still_warns_that_the_command_may_need_more() {
    let mut fixture = Fixture::new();
    fixture.ran(&["link"], 5, How::OutOfMemory, 512 * MIB, Some(512 * MIB));
    fixture.ran_read_closely(&["link"], 200 * MIB, 400 * MIB);
    let (text, json) = fixture.earlier(&["link"]);
    assert_eq!(json["counted_at"]["size"], 200 * MIB);
    assert!(text.contains("  200 MiB  400 MiB "), "{text}");
    assert!(text.contains("; job 1 ran out of memory"), "{text}");
}

#[test]
fn first_words_list_each_command_that_begins_with_them_apart() {
    let mut fixture = Fixture::new();
    fixture.ran(&["cargo", "test", "-p", "a"], 60, GOOD, 300 * MIB, None);
    fixture.ran(&["cargo", "test", "-p", "a"], 90, GOOD, 200 * MIB, None);
    let failed = How::Exited { code: 1 };
    fixture.ran(&["cargo", "test", "-p", "a"], 900, failed, MIB, None);
    fixture.ran(&["cargo", "test", "-p", "b c"], 9, failed, 50 * MIB, None);
    fixture.ran(&["cargo", "testing"], 5, GOOD, MIB, None);
    fixture.ran(&["cargo", "build"], 5, GOOD, MIB, None);

    let (text, json) = fixture.earlier(&["cargo", "test"]);
    assert!(
        text.starts_with(
            "no job here ran exactly cargo test\n\ncommands that begin with cargo test:\n"
        ),
        "{text}"
    );
    let rows: Vec<Vec<&str>> = text.lines().skip(4).map(cells).collect();
    assert_eq!(rows.len(), 2, "{text}");
    assert_eq!(rows[0][0], "4");
    assert_eq!(
        rows[0][2..],
        ["1", "-", "50 MiB", "none", "cargo test -p 'b c'"]
    );
    assert_eq!(
        rows[1][2..],
        ["3", "-", "300 MiB", "1m 30s", "cargo test -p a"]
    );
    let commands = json["commands_beginning_with_it"].as_array().unwrap();
    assert_eq!(commands[1]["command"], json!(["cargo", "test", "-p", "a"]));
    assert_eq!(commands[1]["longest_good_run"], "PT1M30S");
}

#[test]
fn a_command_that_begins_others_shows_its_own_runs_and_theirs() {
    let mut fixture = Fixture::new();
    fixture.ran(&["make"], 5, GOOD, 10 * MIB, None);
    fixture.ran(&["make", "check"], 5, GOOD, 90 * MIB, None);
    let (text, json) = fixture.earlier(&["make"]);
    assert_eq!(json["runs_in_all"], 1);
    assert!(text.contains("would count it at 10 MiB"), "{text}");
    assert!(
        text.contains("\n\ncommands that begin with make:\n"),
        "{text}"
    );
}

#[test]
fn a_command_that_runs_for_the_first_time_is_counted_at_the_need_it_names() {
    let mut fixture = Fixture::new();
    fixture.starts(&["make"], None);
    let (text, json) = fixture.earlier(&["make"]);
    assert!(
        text.contains("would count it at the need it names"),
        "{text}"
    );
    assert_eq!(json["counted_at"], Value::Null);
    assert_eq!(json["latest_runs"][0]["running"]["so_far"], "PT1M");
}

#[test]
fn a_command_that_never_ran_says_so() {
    let mut fixture = Fixture::new();
    fixture.ran(&["make", "check"], 5, GOOD, MIB, None);
    let (text, _) = fixture.earlier(&["make", "docs"]);
    assert_eq!(
        text,
        "never ran: no job here ran make docs, or a command that begins with it"
    );
}

#[test]
fn a_long_history_is_cut_and_says_how_much_was_left_out() {
    let mut fixture = Fixture::new();
    for run in 0..=RUNS_SHOWN {
        fixture.ran(&["make"], 5, GOOD, MIB, None);
        fixture.ran(&["try", &run.to_string()], 5, GOOD, MIB, None);
    }
    for run in RUNS_SHOWN + 1..COMMANDS_SHOWN + 2 {
        fixture.ran(&["try", &run.to_string()], 5, GOOD, MIB, None);
    }
    let (text, json) = fixture.earlier(&["make"]);
    assert!(text.contains("\n1 older run left out\n"), "{text}");
    assert_eq!(json["runs_in_all"], RUNS_SHOWN + 1);
    let (text, json) = fixture.earlier(&["try"]);
    assert!(text.contains("\n2 more commands left out: "), "{text}");
    let commands = json["commands_beginning_with_it"].as_array().unwrap();
    assert_eq!(commands.len(), COMMANDS_SHOWN + 2);
}
