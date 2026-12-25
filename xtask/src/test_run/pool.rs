use std::cmp::Reverse;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use wait4::{ResUse, Wait4};

use super::build::Executable;
use super::managers::{Manager, Managers};
use super::silence::Silence;
use super::times::Times;
use super::unfinished::{Unfinished, end_with_its_children, not_finished};

pub const TOOK: &str = "     Took ";
const NAMED_AS_COSTLIEST: usize = 10;
const FAILED_TESTS_EXIT: i32 = 101;
const NAME_WHAT_RUNS_EVERY: Duration = Duration::from_secs(60);

#[expect(
    clippy::disallowed_methods,
    reason = "how long a test executable took is measured around its run, on the monotonic clock"
)]
fn now() -> Instant {
    Instant::now()
}

pub const LONGER_THAN_ANY_TEST_PROGRAM: Duration = Duration::from_secs(600);
const MOST_THREADS: usize = 6;

#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    pub at_once: usize,
    pub threads: usize,
    pub limit: Duration,
}

impl Shape {
    pub fn of(cores: usize) -> Shape {
        let at_once = (cores / 2).clamp(1, 8);
        Shape {
            at_once,
            threads: (cores / at_once).max(1),
            limit: LONGER_THAN_ANY_TEST_PROGRAM,
        }
    }

    pub fn of_targets(cores: usize, targets: usize) -> Shape {
        let threads = cores.clamp(1, MOST_THREADS);
        let at_once = targets.clamp(1, 2).min(threads);
        Shape {
            at_once,
            threads: threads / at_once,
            limit: LONGER_THAN_ANY_TEST_PROGRAM,
        }
    }

    pub fn alone(&self) -> Shape {
        Shape {
            at_once: 1,
            threads: 1,
            limit: self.limit,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    Passed,
    Failed(Vec<String>),
    Crashed(String),
    PastItsLimit(Unfinished),
}

pub struct Ran<'a> {
    pub executable: &'a Executable,
    pub ended: Ended,
    pub output: String,
    pub took: Duration,
    pub used: Duration,
    pub counts_its_jobs: bool,
    pub services: Option<usize>,
    pub silences: Vec<Silence>,
}

pub struct Docs {
    pub passed: bool,
    pub output: String,
}

impl Docs {
    pub fn of(command: &mut Command, beside: &Path, limit: Duration) -> Docs {
        match output_of(command, beside, limit) {
            Ok(done) => Docs {
                passed: done.used.status.success(),
                output: if done.past_its_limit {
                    format!(
                        "{}the doc tests had not ended after {limit:?}, so the check ended them\n",
                        done.output
                    )
                } else {
                    done.output
                },
            },
            Err(error) => Docs {
                passed: false,
                output: format!("the doc tests could not be run: {error}\n"),
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry<'a> {
    Docs,
    Tests(&'a Executable),
}

impl<'a> Entry<'a> {
    fn title(self) -> &'a str {
        match self {
            Entry::Docs => "doc tests",
            Entry::Tests(executable) => &executable.title,
        }
    }
}

enum End<'a> {
    Docs(Docs),
    Tests(Ran<'a>),
}

pub fn run_all<'a>(
    executables: &'a [Executable],
    words: &(dyn Fn(&'a Executable) -> Vec<&'a str> + Sync),
    docs: &(dyn Fn() -> Docs + Sync),
    shape: &Shape,
    managers: &Managers,
    times: &Times,
    say: &mut dyn FnMut(&str),
) -> (Vec<Ran<'a>>, Docs) {
    let waiting: Vec<Entry<'a>> = std::iter::once(Entry::Docs)
        .chain(
            times
                .longest_first(executables)
                .into_iter()
                .map(Entry::Tests),
        )
        .collect();
    let taken = AtomicUsize::new(0);
    let mut ended: Vec<Ran<'a>> = Vec::new();
    let mut docs_ended: Option<Docs> = None;
    let began = now();
    let mut ends: Vec<Duration> = Vec::new();
    std::thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        for _ in 0..shape.at_once {
            let sender = sender.clone();
            let (waiting, taken) = (&waiting, &taken);
            scope.spawn(move || {
                while let Some(entry) = waiting.get(taken.fetch_add(1, Ordering::Relaxed)) {
                    let _ = sender.send(match entry {
                        Entry::Docs => End::Docs(docs()),
                        Entry::Tests(executable) => {
                            End::Tests(run(executable, shape, managers, &words(executable)))
                        }
                    });
                }
            });
        }
        drop(sender);
        loop {
            match receiver.recv_timeout(NAME_WHAT_RUNS_EVERY) {
                Ok(End::Tests(ran)) => {
                    ends.push(began.elapsed());
                    say(&told(&ran));
                    ended.push(ran);
                }
                Ok(End::Docs(docs)) => {
                    say(docs_told(&docs));
                    docs_ended = Some(docs);
                }
                Err(RecvTimeoutError::Timeout) => {
                    let begun = waiting.iter().take(taken.load(Ordering::Relaxed));
                    let all_ended = ended.iter().map(|ran| Entry::Tests(ran.executable));
                    let all_ended = all_ended.chain(docs_ended.iter().map(|_| Entry::Docs));
                    say(&still_running(
                        begun.copied(),
                        &all_ended.collect::<Vec<_>>(),
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    say(&told_of_the_end(&ends));
    let docs = docs_ended.unwrap_or_else(|| Docs {
        passed: false,
        output: String::from("the pool ended without a result of the doc tests\n"),
    });
    (ended, docs)
}

fn docs_told(docs: &Docs) -> &str {
    if docs.passed {
        &docs.output
    } else {
        "     Failed doc tests, shown at the end\n"
    }
}

fn still_running<'a>(begun: impl Iterator<Item = Entry<'a>>, ended: &[Entry<'_>]) -> String {
    let titles: Vec<&str> = begun
        .filter(|entry| !ended.contains(entry))
        .map(Entry::title)
        .collect();
    format!("still running: {}\n", titles.join(", "))
}

fn told_of_the_end(ends: &[Duration]) -> String {
    let [.., before, last] = ends else {
        return String::new();
    };
    format!(
        "{TOOK}{:.1}s in all, and the last test executable ended {:.1}s after the one before it\n",
        last.as_secs_f64(),
        last.saturating_sub(*before).as_secs_f64()
    )
}

pub fn told_of_the_processor_time(root: &Path, ran: &[Ran<'_>]) -> String {
    let mut costliest_first: Vec<&Ran<'_>> = ran.iter().collect();
    costliest_first.sort_by_key(|ran| Reverse(ran.used));
    let total: Duration = ran.iter().map(|ran| ran.used).sum();
    let mut told = format!(
        "{TOOK}{:.1}s of processor time in the {} test file(s) that ran\n",
        total.as_secs_f64(),
        ran.len()
    );
    for ran in costliest_first.iter().take(NAMED_AS_COSTLIEST) {
        told += &format!(
            "{TOOK}{:.1}s of processor time: {}\n",
            ran.used.as_secs_f64(),
            super::in_the_workspace(root, ran.executable)
        );
    }
    told
}

fn told(ran: &Ran<'_>) -> String {
    let title = &ran.executable.title;
    let how = match &ran.ended {
        Ended::Passed => format!("     Running {title}\n{}", ran.output),
        Ended::Failed(names) => format!(
            "     Failed {title}: {} test(s), shown at the end\n",
            names.len()
        ),
        Ended::Crashed(_) => format!("     Crashed {title}, shown at the end\n"),
        Ended::PastItsLimit(unfinished) => {
            format!("     Ended {title}, shown at the end: {unfinished}\n")
        }
    };
    format!("{how}{TOOK}{:.1}s: {title}\n", ran.took.as_secs_f64())
}

pub fn run<'a>(
    executable: &'a Executable,
    shape: &Shape,
    managers: &Managers,
    args: &[&str],
) -> Ran<'a> {
    run_command(executable, shape.limit, managers, &|| {
        let mut command = executable.command(shape.threads);
        command.args(args);
        command
    })
}

pub fn run_command<'a>(
    executable: &'a Executable,
    limit: Duration,
    managers: &Managers,
    command: &dyn Fn() -> Command,
) -> Ran<'a> {
    let beside = executable.path.parent().unwrap_or(Path::new("."));
    let began = now();
    let given = managers.take().and_then(|manager| {
        let asked = command();
        Ok(match manager {
            Some(manager) => (manager.holding(&asked)?, Some(manager)),
            None => (asked, None),
        })
    });
    let (mut asked, manager, mut not_counted) = match given {
        Ok((asked, manager)) => (asked, manager, None),
        Err(error) => (command(), None, Some(error)),
    };
    let measured = |manager: &Manager| Ok((manager.used()?, manager.services_started()?));
    let before = manager.as_ref().map(measured);
    let (done, silences) =
        managers.silences_during(manager.as_ref(), || output_of(&mut asked, beside, limit));
    let after = manager.as_ref().map(measured);
    let with_its_jobs: Option<(Duration, usize)> = match (before, after) {
        (Some(Ok((used_before, started_before))), Some(Ok((used, started)))) => Some((
            used.saturating_sub(used_before),
            started.saturating_sub(started_before),
        )),
        (Some(Err(error)), _) | (_, Some(Err(error))) => {
            not_counted = Some(error);
            None
        }
        _ => None,
    };
    if let Some(manager) = manager {
        manager.end_what_is_left();
        managers.give_back(manager);
    }
    let (ended, mut output, by_itself) = match done {
        Ok(done) => (
            if done.past_its_limit {
                let mut list = command();
                list.args(["--list", "--format", "terse"]);
                let listed = output_of(&mut list, beside, limit)
                    .map(|listed| listed.output)
                    .unwrap_or_default();
                Ended::PastItsLimit(Unfinished {
                    after: limit,
                    tests: not_finished(&listed, &done.output),
                })
            } else {
                how_it_ended(done.used.status, &done.output)
            },
            done.output,
            done.used.rusage.utime + done.used.rusage.stime,
        ),
        Err(error) => (
            Ended::Crashed(format!("could not be run: {error}")),
            String::new(),
            Duration::ZERO,
        ),
    };
    if let Some(error) = not_counted {
        output += &format!(
            "the jobs it started are not in its processor time, nor its services in their count: {error:#}\n"
        );
    }
    Ran {
        executable,
        ended,
        output,
        took: began.elapsed(),
        used: with_its_jobs.map_or(by_itself, |(used, _)| used),
        counts_its_jobs: with_its_jobs.is_some(),
        services: with_its_jobs.map(|(_, services)| services),
        silences,
    }
}

struct Done {
    used: ResUse,
    past_its_limit: bool,
    output: String,
}

fn output_of(command: &mut Command, beside: &Path, limit: Duration) -> std::io::Result<Done> {
    let file = tempfile::tempfile_in(beside)?;
    command
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file.try_clone()?);
    let (used, reached) = ended_within(limit, || command.spawn())?;
    Ok(Done {
        past_its_limit: reached && !used.status.success(),
        used,
        output: written_to(&file)?,
    })
}

pub fn ended_within<E: From<std::io::Error>>(
    limit: Duration,
    start: impl FnOnce() -> Result<Child, E>,
) -> Result<(ResUse, bool), E> {
    std::thread::scope(|scope| {
        let (started, starts) = mpsc::channel::<u32>();
        let (ended, ends) = mpsc::channel::<()>();
        let watch_started_first = std::thread::Builder::new().spawn_scoped(scope, move || {
            let Ok(pid) = starts.recv() else {
                return false;
            };
            let reached = ends.recv_timeout(limit) == Err(RecvTimeoutError::Timeout);
            if reached {
                end_with_its_children(pid);
            }
            reached
        })?;
        let child = start()?;
        let _ = started.send(child.id());
        let used = child.wait4();
        drop(ended);
        let reached = watch_started_first.join().unwrap_or_default();
        Ok((used?, reached))
    })
}

pub fn written_to(file: &File) -> std::io::Result<String> {
    let mut written = vec![0; usize::try_from(file.metadata()?.len()).unwrap_or(usize::MAX)];
    file.read_exact_at(&mut written, 0)?;
    Ok(String::from_utf8_lossy(&written).into_owned())
}

fn how_it_ended(status: ExitStatus, output: &str) -> Ended {
    if status.success() {
        return Ended::Passed;
    }
    match failed_tests(output) {
        Some(names) if status.code() == Some(FAILED_TESTS_EXIT) => Ended::Failed(names),
        _ => Ended::Crashed(status.to_string()),
    }
}

pub fn failed_tests(output: &str) -> Option<Vec<String>> {
    let lines: Vec<&str> = output.lines().collect();
    let result = lines
        .iter()
        .rposition(|line| line.starts_with("test result: FAILED. "))?;
    let count: usize = lines[result]
        .split("; ")
        .find_map(|part| part.strip_suffix(" failed"))?
        .parse()
        .ok()?;
    let list = lines[..result]
        .iter()
        .rposition(|line| *line == "failures:")?;
    let names: Vec<String> = lines[list + 1..result]
        .iter()
        .filter_map(|line| line.strip_prefix("    "))
        .map(String::from)
        .collect();
    (count > 0 && names.len() == count).then_some(names)
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;

    use super::*;

    const TWO_FAILED: &str = "running 3 tests\ntest a::fine ... ok\ntest a::panics - should panic ... a child wrote here\nFAILED\ntest b ... FAILED\n\nfailures:\n\n---- b stdout ----\nfailures:\n    quoted\n\n\nfailures:\n    a::panics\n    b\n\ntest result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\n";

    const NOTHING_MORE_STARTS: &str =
        "test_run::pool::tests::in_a_process_that_may_start_nothing_more";
    const IN_ITS_OWN_PROCESS_ENV: &str = "XTASK_MAY_START_NOTHING_MORE";

    #[test]
    #[ignore = "the test beside it starts it as a process of its own, because the limit it sets lasts as long as its process"]
    fn in_a_process_that_may_start_nothing_more() {
        if std::env::var_os(IN_ITS_OWN_PROCESS_ENV).is_none() {
            return;
        }
        let start = || Command::new("true").spawn();
        let limit = Duration::from_secs(60);
        assert!(ended_within(limit, start).unwrap().0.status.success());
        let stopped_once_it_started = ended_within(limit, || {
            let child = start();
            os::start_nothing_more_and_end_descendants(limit);
            child
        });
        assert!(stopped_once_it_started.is_err());
        assert!(ended_within(limit, start).is_err());
    }

    #[test]
    fn a_stop_while_a_program_starts_is_an_error_and_no_panic() {
        let ran = Command::new(os::executable().unwrap())
            .args(["--exact", NOTHING_MORE_STARTS, "--ignored", "--nocapture"])
            .env(IN_ITS_OWN_PROCESS_ENV, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(
            ran.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&ran.stderr)
        );
    }

    fn exited(code: i32) -> ExitStatus {
        ExitStatus::from_raw(code << 8)
    }

    #[test]
    fn the_pool_has_no_more_threads_than_cores() {
        let shape = |cores| {
            let Shape {
                at_once, threads, ..
            } = Shape::of(cores);
            (at_once, threads)
        };
        assert_eq!(
            [1, 2, 4, 16, 24, 64].map(shape),
            [(1, 1), (1, 2), (2, 2), (8, 2), (8, 3), (8, 8)]
        );
    }

    #[test]
    fn a_target_run_by_itself_gets_the_threads_cargo_test_gives_it_and_never_one_for_each_core_of_many()
     {
        for (cores, threads) in [(1, 1), (4, 4), (6, 6), (24, 6), (128, 6)] {
            assert_eq!(
                Shape::of_targets(cores, 1).threads,
                threads,
                "{cores} cores"
            );
            let several = Shape::of_targets(cores, 10);
            assert!(
                several.at_once * several.threads <= threads,
                "ten targets get no more than one: {several:?}"
            );
        }
        assert!(
            include_str!("../../../.cargo/config.toml")
                .contains(&format!("RUST_TEST_THREADS = \"{MOST_THREADS}\"\n")),
            "give RUST_TEST_THREADS in .cargo/config.toml and MOST_THREADS the same number: with a thread for each core, the programs that start many processes take several times the processor time and no less time on the clock"
        );
    }

    #[test]
    fn a_long_silence_names_only_what_has_begun_and_not_ended() {
        let [ended, running] = ["tests/ended.rs", "tests/running.rs"].map(|title| Executable {
            path: title.into(),
            source: title.into(),
            manifest: "Cargo.toml".into(),
            title: title.into(),
            programs: Vec::new(),
        });
        let [ended, running] = [&ended, &running].map(Entry::Tests);
        let told = |ended: &[Entry<'_>]| {
            still_running([Entry::Docs, ended[0], running].into_iter(), ended)
        };
        assert_eq!(
            [told(&[ended]), told(&[ended, Entry::Docs])],
            [
                "still running: doc tests, tests/running.rs\n",
                "still running: tests/running.rs\n"
            ],
            "a gate killed at its time limit must show which test hung"
        );
    }

    #[test]
    fn the_end_says_how_long_the_last_executable_ran_on_after_the_one_before_it() {
        let ends = [10, 60, 75].map(Duration::from_secs);
        assert_eq!(
            told_of_the_end(&ends),
            "     Took 75.0s in all, and the last test executable ended 15.0s after the one before it\n"
        );
        assert_eq!(told_of_the_end(&ends[..1]), "");
    }

    #[test]
    fn the_total_and_the_ten_costliest_files_are_told_costliest_first() {
        let executables: Vec<Executable> = (1..=12)
            .map(|number| Executable {
                path: "made_up".into(),
                source: format!("/w/a/tests/t{number}.rs").into(),
                manifest: "/w/a/Cargo.toml".into(),
                title: String::from("made up"),
                programs: Vec::new(),
            })
            .collect();
        let ran: Vec<Ran<'_>> = executables
            .iter()
            .zip(1..)
            .map(|(executable, seconds)| Ran {
                executable,
                ended: Ended::Passed,
                output: String::new(),
                took: Duration::ZERO,
                used: Duration::from_secs(seconds),
                counts_its_jobs: true,
                services: None,
                silences: Vec::new(),
            })
            .collect();
        let told = told_of_the_processor_time(Path::new("/w"), &ran);
        let lines: Vec<&str> = told.lines().collect();
        assert_eq!(lines.len(), 11, "{told}");
        assert_eq!(
            [lines[0], lines[1], lines[10]],
            [
                "     Took 78.0s of processor time in the 12 test file(s) that ran",
                "     Took 12.0s of processor time: a/tests/t12.rs",
                "     Took 3.0s of processor time: a/tests/t3.rs",
            ]
        );
    }

    #[test]
    fn failed_tests_are_named_from_the_closing_list_even_when_a_child_split_their_line() {
        assert_eq!(
            how_it_ended(exited(101), TWO_FAILED),
            Ended::Failed(vec!["a::panics".into(), "b".into()])
        );
        assert_eq!(how_it_ended(exited(0), ""), Ended::Passed);
    }

    #[test]
    fn an_end_the_closing_list_does_not_explain_is_a_crash() {
        let miscounted = TWO_FAILED.replace("2 failed", "3 failed");
        for (status, output) in [
            (exited(101), miscounted.as_str()),
            (exited(101), "error: no such option\n"),
            (exited(3), TWO_FAILED),
            (ExitStatus::from_raw(6), TWO_FAILED),
        ] {
            assert!(
                matches!(how_it_ended(status, output), Ended::Crashed(_)),
                "{status} {output}"
            );
        }
    }
}
