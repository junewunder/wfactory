use std::os::unix::process::CommandExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{ArgGroup, Parser};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;

use super::build::{self, Executable};
use super::managers::Managers;
use super::pool::{self, Ended, LONGER_THAN_ANY_TEST_PROGRAM, Ran};
use super::rerun::ONE_PASSED;

const LOOKS_FOR_SIGNALS_EVERY: Duration = Duration::from_millis(50);
const ENDING_COPIES: Duration = Duration::from_secs(1);
const NOT_REACHED_BY_WHAT_INTERRUPTS_THIS: i32 = 0;
const OWN_STATUS: &str = "/proc/self/status";
const SIGNALS_IGNORED: &str = "SigIgn:";
const HANGUP_BIT: u64 = 1 << (SIGHUP - 1);

#[derive(Debug, Parser)]
#[command(
    bin_name = "cargo xtask repeat",
    about = "Run one test many times over and say how often it failed and how",
    after_help = "The test is built once. Each run is a process of its own that runs this test alone, also when it is marked #[ignore]. A run that has not ended after ten minutes is ended and counts as failed. The whole output of the first failure is printed, then how many runs failed and how long the shortest and the longest took. The command fails when a run failed, when no test has the name, and when it is interrupted, and it ends every copy that still runs.\n\nMany tests fail only beside others: give --at-once a number above the count of cores to look for those.\n\nExample: cargo xtask repeat -p lane --test check_runs a::test_by_its_whole_name --runs 200 --at-once 32 --until-fails",
    group(ArgGroup::new("target").required(true))
)]
struct Asked {
    #[arg(short, long, help = "The package the test is in")]
    package: String,
    #[arg(
        long,
        value_name = "FILE",
        group = "target",
        help = "The test is in this integration test"
    )]
    test: Option<String>,
    #[arg(
        long,
        group = "target",
        help = "The test is a unit test of the library"
    )]
    lib: bool,
    #[arg(
        long,
        value_name = "PROGRAM",
        group = "target",
        help = "The test is a unit test of this program"
    )]
    bin: Option<String>,
    #[arg(help = "The test's whole name, with its modules, as cargo test prints it")]
    name: String,
    #[arg(
        long,
        value_name = "COUNT",
        value_parser = clap::value_parser!(u32).range(1..),
        help = "How many times to run it"
    )]
    runs: u32,
    #[arg(
        long,
        value_name = "COUNT",
        default_value_t = 1,
        value_parser = clap::value_parser!(u32).range(1..),
        help = "How many copies run together"
    )]
    at_once: u32,
    #[arg(long, help = "Stop at the first failure, and end the other copies")]
    until_fails: bool,
}

impl Asked {
    fn target(&self) -> Vec<String> {
        let mut words = vec![String::from(super::PACKAGE), self.package.clone()];
        for (flag, name) in [("--test", &self.test), ("--bin", &self.bin)] {
            if let Some(name) = name {
                words.extend([String::from(flag), name.clone()]);
            }
        }
        words.extend(self.lib.then(|| String::from("--lib")));
        words
    }
}

#[derive(Debug, Default)]
struct Tally {
    ended: usize,
    failed: usize,
    shortest_and_longest: Option<(Duration, Duration)>,
}

impl Tally {
    fn add(&mut self, took: Duration, failed: bool) {
        self.ended += 1;
        self.failed += usize::from(failed);
        let (shortest, longest) = self.shortest_and_longest.unwrap_or((took, took));
        self.shortest_and_longest = Some((shortest.min(took), longest.max(took)));
    }

    fn told(&self) -> String {
        let times = self
            .shortest_and_longest
            .map_or(String::new(), |(shortest, longest)| {
                format!(
                    ": the shortest took {:.2}s, the longest {:.2}s",
                    shortest.as_secs_f64(),
                    longest.as_secs_f64()
                )
            });
        format!("{} of {} runs failed{times}", self.failed, self.ended)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stopped {
    AllRan,
    AtAFailure,
    BySignal(i32),
}

pub fn run(root: &Path) -> anyhow::Result<()> {
    repeat(root, &Asked::parse_from(std::env::args_os().skip(1)))
}

fn repeat(root: &Path, asked: &Asked) -> anyhow::Result<()> {
    let target = asked.target();
    let executables = build::executables(root, &target)?;
    let [executable] = executables.as_slice() else {
        bail!(
            "{} is not one test executable: name one file, library or program",
            target.join(" ")
        );
    };
    refuse_an_unknown_name(executable, &asked.name)?;
    let (tally, stopped) = run_copies(executable, asked)?;
    println!("{}", tally.told());
    match stopped {
        Stopped::BySignal(signal) => bail!(
            "interrupted by signal {signal} after {} of {} runs",
            tally.ended,
            asked.runs
        ),
        Stopped::AllRan | Stopped::AtAFailure if tally.failed > 0 => bail!(
            "{} does not always pass: the whole output of its first failure is above",
            asked.name
        ),
        Stopped::AllRan | Stopped::AtAFailure => Ok(()),
    }
}

fn refuse_an_unknown_name(executable: &Executable, name: &str) -> anyhow::Result<()> {
    let listed = executable.tests_listed(&[])?;
    if listed.iter().any(|test| test == name) {
        return Ok(());
    }
    let alike: Vec<&str> = listed
        .iter()
        .map(String::as_str)
        .filter(|test| test.contains(name))
        .collect();
    let instead = if alike.is_empty() {
        format!(
            "it has {} tests, and none has that in its name",
            listed.len()
        )
    } else {
        format!("these have it in their name:\n{}", alike.join("\n"))
    };
    bail!(
        "no test in {} is called {name}, so nothing ran. Give the test's whole name: {instead}",
        executable.title
    )
}

fn run_copies(executable: &Executable, asked: &Asked) -> anyhow::Result<(Tally, Stopped)> {
    let mut signals = Signals::new(signals_that_end_this())
        .context("cannot watch for the signals that end the copies")?;
    let runs = usize::try_from(asked.runs)?;
    let begun = AtomicUsize::new(0);
    let mut tally = Tally::default();
    let stopped = std::thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        for _ in 0..asked.at_once.min(asked.runs) {
            let sender = sender.clone();
            let begun = &begun;
            scope.spawn(move || {
                while begun.fetch_add(1, Ordering::Relaxed) < runs {
                    let ran = run_alone(executable, &asked.name, LONGER_THAN_ANY_TEST_PROGRAM);
                    if asked.until_fails && ran.ended != Ended::Passed {
                        begun.store(runs, Ordering::Relaxed);
                    }
                    let _ = sender.send(ran);
                }
            });
        }
        drop(sender);
        let stopped = loop {
            let ran = receiver.recv_timeout(LOOKS_FOR_SIGNALS_EVERY);
            if let Some(signal) = signals.pending().next() {
                break Stopped::BySignal(signal);
            }
            let ran = match ran {
                Ok(ran) => ran,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Stopped::AllRan,
            };
            let failed = ran.ended != Ended::Passed;
            tally.add(ran.took, failed);
            if failed && tally.failed == 1 {
                print!("{}", super::set_apart_from_the_list(&super::in_full(&ran)));
            }
            if failed && asked.until_fails {
                break Stopped::AtAFailure;
            }
        };
        begun.store(runs, Ordering::Relaxed);
        let _ = os::adopt_orphans();
        while !matches!(
            receiver.recv_timeout(LOOKS_FOR_SIGNALS_EVERY),
            Err(RecvTimeoutError::Disconnected)
        ) {
            os::start_nothing_more_and_end_descendants(ENDING_COPIES);
        }
        os::start_nothing_more_and_end_descendants(ENDING_COPIES);
        stopped
    });
    Ok((tally, stopped))
}

fn run_alone<'a>(executable: &'a Executable, name: &str, limit: Duration) -> Ran<'a> {
    let managers = Managers::none(String::from("no processor time is told of a repeated test"));
    let mut ran = pool::run_command(executable, limit, &managers, &|| {
        let mut command = executable.command(1);
        command
            .args(["--exact", "--include-ignored", name])
            .process_group(NOT_REACHED_BY_WHAT_INTERRUPTS_THIS);
        command
    });
    if ran.ended == Ended::Passed && !ran.output.contains(ONE_PASSED) {
        ran.ended = Ended::Crashed(String::from(
            "exit status: 0, but it never said that the test passed",
        ));
    }
    ran
}

fn signals_that_end_this() -> Vec<i32> {
    let mut signals = vec![SIGTERM, SIGINT, SIGQUIT];
    signals.extend((!this_ignores_a_hangup()).then_some(SIGHUP));
    signals
}

fn this_ignores_a_hangup() -> bool {
    ignores_a_hangup(&std::fs::read_to_string(OWN_STATUS).unwrap_or_default())
}

fn ignores_a_hangup(status: &str) -> bool {
    status
        .lines()
        .find_map(|line| line.strip_prefix(SIGNALS_IGNORED))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .is_some_and(|ignored| ignored & HANGUP_BIT != 0)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::{Child, Command, Output, Stdio};

    use super::*;

    const THE_COMMAND: &str = "test_run::repeat::tests::the_command_itself";
    const ROOT_ENV: &str = "XTASK_REPEAT_ROOT";
    const WORDS_ENV: &str = "XTASK_REPEAT_WORDS";
    const TRIES: u32 = 3000;
    const BETWEEN_TRIES: Duration = Duration::from_millis(20);

    const FIXTURE: &str = r#"
use std::io::Write;
use std::os::unix::process::CommandExt;

fn count(kept_in: &str) -> usize {
    std::fs::read_to_string(kept_in).map_or(0, |kept| kept.lines().count())
}

fn add(kept_in: &str, line: u32) {
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(kept_in).unwrap();
    file.write_all(format!("{line}\n").as_bytes()).unwrap();
}

fn wait_for(kept_in: &str, lines: usize) {
    for _ in 0..3000 {
        if count(kept_in) >= lines {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("waited alone");
}

fn stay() {
    let mut apart = std::process::Command::new("sleep").arg("600").process_group(0).spawn().unwrap();
    add("pids", std::process::id());
    add("pids", apart.id());
    apart.wait().unwrap();
}

#[test]
fn every_third_fails() {
    add("runs", 0);
    let run = count("runs");
    println!("this is run {run}");
    assert!(run % 3 != 0);
}

#[test]
#[ignore]
fn four_meet() {
    add("met", 0);
    wait_for("met", 4);
}

#[test]
fn leaves_early() {
    std::process::exit(0);
}

#[test]
fn stays() {
    stay();
}

#[test]
fn one_fails_beside_one_that_stays() {
    if std::fs::File::create_new("first").is_ok() {
        wait_for("pids", 2);
        panic!("the first one fails");
    }
    stay();
}
"#;

    struct Fixture(tempfile::TempDir);

    impl Fixture {
        fn new() -> Fixture {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir(root.path().join("tests")).unwrap();
            std::fs::write(
                root.path().join("Cargo.toml"),
                "[package]\nname = \"made-up\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n[profile.dev]\ndebug = false\n",
            )
            .unwrap();
            std::fs::write(root.path().join("tests/now_and_then.rs"), FIXTURE).unwrap();
            Fixture(root)
        }

        fn command(&self, words: &str) -> Command {
            let mut command = Command::new(os::executable().unwrap());
            command
                .args(["--exact", THE_COMMAND, "--ignored", "--nocapture"])
                .env(ROOT_ENV, self.0.path())
                .env(
                    WORDS_ENV,
                    format!("repeat -p made-up --test now_and_then {words}"),
                )
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            command
        }

        fn ran(&self, words: &str) -> (Option<i32>, String) {
            code_and_text(&self.command(words).output().unwrap())
        }

        fn pids(&self) -> Vec<PathBuf> {
            std::fs::read_to_string(self.0.path().join("pids"))
                .unwrap_or_default()
                .lines()
                .map(|pid| Path::new("/proc").join(pid))
                .collect()
        }
    }

    fn code_and_text(output: &Output) -> (Option<i32>, String) {
        let text = [&output.stdout, &output.stderr].map(|text| String::from_utf8_lossy(text));
        (output.status.code(), text.concat())
    }

    fn until(what: &str, mut holds: impl FnMut() -> bool) {
        for _ in 0..TRIES {
            if holds() {
                return;
            }
            std::thread::sleep(BETWEEN_TRIES);
        }
        panic!("{what} never came");
    }

    fn signal_its_whole_group(running: &Child, signal: &str) {
        let sent = Command::new("kill")
            .args([signal, "--", &format!("-{}", running.id())])
            .status()
            .unwrap();
        assert!(sent.success());
    }

    fn ended_soon(mut running: Child, signal: &str) -> Output {
        for _ in 0..TRIES {
            if running.try_wait().unwrap().is_some() {
                return running.wait_with_output().unwrap();
            }
            std::thread::sleep(BETWEEN_TRIES);
        }
        running.kill().unwrap();
        running.wait().unwrap();
        panic!("{signal} did not end the command");
    }

    #[test]
    #[ignore = "the tests beside it start it as a process of its own, to see the command's exit code and send it signals"]
    fn the_command_itself() {
        let (Some(root), Ok(words)) = (std::env::var_os(ROOT_ENV), std::env::var(WORDS_ENV)) else {
            return;
        };
        let asked = Asked::parse_from(words.split(' '));
        let Err(error) = repeat(Path::new(&root), &asked) else {
            std::process::exit(0);
        };
        eprintln!("{}", crate::told(&error));
        let failed = crate::error_exit(&error) == std::process::ExitCode::FAILURE;
        std::process::exit(if failed { 1 } else { 75 });
    }

    #[test]
    fn failures_are_counted_the_first_is_shown_whole_and_no_run_without_a_verdict_passes() {
        let fixture = Fixture::new();
        let (code, said) = fixture.ran("every_third_fails --runs 9");
        assert_eq!(code, Some(1), "{said}");
        assert!(
            said.contains("\n3 of 9 runs failed: the shortest took "),
            "{said}"
        );
        assert_eq!(said.matches("this is run ").count(), 1, "{said}");
        assert!(said.contains("this is run 3\n"), "{said}");
        assert!(
            said.contains("test result: FAILED. 0 passed; 1 failed"),
            "{said}"
        );

        let (code, said) = fixture.ran("every_third_fails --runs 2");
        assert_eq!(code, Some(0), "{said}");
        assert!(said.contains("0 of 2 runs failed"), "{said}");

        let (code, said) = fixture.ran("every_third_fails --runs 9 --until-fails");
        assert_eq!(code, Some(1), "{said}");
        assert!(said.contains("1 of 1 runs failed"), "{said}");

        let (code, said) = fixture.ran("every_third_fails --runs 200 --at-once 32 --until-fails");
        assert_eq!(code, Some(1), "{said}");
        assert!(said.contains(" runs failed: the shortest took "), "{said}");

        let (code, said) = fixture.ran("every_third --runs 9");
        assert_eq!(code, Some(1), "{said}");
        assert!(
            said.contains("is called every_third, so nothing ran"),
            "{said}"
        );
        assert!(said.contains("\nevery_third_fails"), "{said}");

        let (code, said) = fixture.ran("leaves_early --runs 2");
        assert_eq!(code, Some(1), "{said}");
        assert!(said.contains("2 of 2 runs failed"), "{said}");
    }

    #[test]
    fn as_many_copies_as_asked_for_run_together() {
        let (code, said) = Fixture::new().ran("four_meet --runs 4 --at-once 4");
        assert_eq!(code, Some(0), "{said}");
        assert!(said.contains("0 of 4 runs failed"), "{said}");
    }

    #[test]
    fn a_copy_that_never_ends_is_ended_at_its_limit_and_names_its_test() {
        let fixture = Fixture::new();
        let target = ["-p", "made-up", "--test", "now_and_then"].map(String::from);
        let executables = build::executables(fixture.0.path(), &target).unwrap();
        let ran = run_alone(&executables[0], "four_meet", Duration::from_secs(1));
        let Ended::PastItsLimit(unfinished) = ran.ended else {
            panic!("{:?}: {}", ran.ended, ran.output);
        };
        assert_eq!(unfinished.tests, ["four_meet"]);
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "finds in /proc what a copy started"
    )]
    fn no_copy_and_nothing_a_copy_started_outlives_the_command() {
        let fixture = Fixture::new();
        let hangup = (!this_ignores_a_hangup()).then_some("-HUP");
        for signal in ["-INT", "-TERM", "-QUIT"].into_iter().chain(hangup) {
            let running = fixture
                .command("stays --runs 9 --at-once 2")
                .process_group(0)
                .spawn()
                .unwrap();
            until("the second copy", || fixture.pids().len() == 4);
            let started = fixture.pids();
            assert!(started.iter().all(|process| process.exists()));
            signal_its_whole_group(&running, signal);
            let (code, said) = code_and_text(&ended_soon(running, signal));
            assert_eq!(code, Some(1), "{signal}: {said}");
            assert!(said.contains("after 0 of 9 runs"), "{signal}: {said}");
            assert_eq!(fixture.pids(), started, "{signal}: another copy began");
            assert!(
                !started.iter().any(|process| process.exists()),
                "{signal}: {started:?}"
            );
            std::fs::remove_file(fixture.0.path().join("pids")).unwrap();
        }

        let (code, said) =
            fixture.ran("one_fails_beside_one_that_stays --runs 9 --at-once 2 --until-fails");
        assert_eq!(code, Some(1), "{said}");
        assert!(said.contains("the first one fails"), "{said}");
        assert!(said.contains("1 of 1 runs failed"), "{said}");
        let started = fixture.pids();
        assert_eq!(started.len(), 2);
        assert!(
            !started.iter().any(|process| process.exists()),
            "{started:?}"
        );
    }

    #[test]
    fn a_hangup_ignored_for_nohup_stays_ignored() {
        assert!(ignores_a_hangup(
            "Name:\txtask\nSigIgn:\t0000000000000001\n"
        ));
        assert!(!ignores_a_hangup("SigIgn:\t0000000000001000\n"));
    }

    #[test]
    fn one_target_a_name_and_a_count_of_runs_are_needed() {
        let target = |words: &str| {
            Asked::try_parse_from(words.split(' ')).map(|asked| asked.target().join(" "))
        };
        for (words, wanted) in [
            ("repeat -p a --test t name --runs 2", "-p a --test t"),
            ("repeat -p a --lib name --runs 2", "-p a --lib"),
            ("repeat -p a --bin b name --runs 2", "-p a --bin b"),
        ] {
            assert_eq!(target(words).unwrap(), wanted);
        }
        for words in [
            "repeat -p a name --runs 2",
            "repeat -p a --lib --bin b name --runs 2",
            "repeat -p a --lib --runs 2",
            "repeat -p a --lib name",
            "repeat -p a --lib name --runs 0",
            "repeat -p a --lib name --runs 2 --at-once 0",
        ] {
            assert!(target(words).is_err(), "{words}");
        }
    }
}
