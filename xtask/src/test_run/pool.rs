use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use super::build::Executable;

const FAILED_TESTS_EXIT: i32 = 101;
const NAME_WHAT_RUNS_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    pub at_once: usize,
    pub threads: usize,
}

impl Shape {
    pub fn of(cores: usize) -> Shape {
        let at_once = (cores / 2).clamp(1, 8);
        Shape {
            at_once,
            threads: (cores / at_once).max(1),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    Passed,
    Failed(Vec<String>),
    Crashed(String),
}

pub struct Ran<'a> {
    pub executable: &'a Executable,
    pub ended: Ended,
    pub output: String,
}

pub struct Docs {
    pub passed: bool,
    pub output: String,
}

impl Docs {
    pub fn of(command: &mut Command, beside: &Path) -> Docs {
        match output_of(command, beside) {
            Ok((status, output)) => Docs {
                passed: status.success(),
                output,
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
    docs: &(dyn Fn() -> Docs + Sync),
    shape: &Shape,
    say: &mut dyn FnMut(&str),
) -> (Vec<Ran<'a>>, Docs) {
    let mut longest_first: Vec<&Executable> = executables.iter().collect();
    longest_first.sort_by_key(|executable| {
        let length = std::fs::metadata(&executable.source).map_or(0, |source| source.len());
        (std::cmp::Reverse(length), &executable.path)
    });
    let waiting: Vec<Entry<'a>> = std::iter::once(Entry::Docs)
        .chain(longest_first.into_iter().map(Entry::Tests))
        .collect();
    let taken = AtomicUsize::new(0);
    let mut ended: Vec<Ran<'a>> = Vec::new();
    let mut docs_ended: Option<Docs> = None;
    std::thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        for _ in 0..shape.at_once {
            let sender = sender.clone();
            let (waiting, taken) = (&waiting, &taken);
            scope.spawn(move || {
                while let Some(entry) = waiting.get(taken.fetch_add(1, Ordering::Relaxed)) {
                    let _ = sender.send(match entry {
                        Entry::Docs => End::Docs(docs()),
                        Entry::Tests(executable) => End::Tests(run(executable, shape.threads, &[])),
                    });
                }
            });
        }
        drop(sender);
        loop {
            match receiver.recv_timeout(NAME_WHAT_RUNS_EVERY) {
                Ok(End::Tests(ran)) => {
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

fn told(ran: &Ran<'_>) -> String {
    let title = &ran.executable.title;
    match &ran.ended {
        Ended::Passed => format!("     Running {title}\n{}", ran.output),
        Ended::Failed(names) => format!(
            "     Failed {title}: {} test(s), shown at the end\n",
            names.len()
        ),
        Ended::Crashed(_) => format!("     Crashed {title}, shown at the end\n"),
    }
}

pub fn run<'a>(executable: &'a Executable, threads: usize, args: &[&str]) -> Ran<'a> {
    let beside = executable.path.parent().unwrap_or(Path::new("."));
    let (ended, output) = match output_of(executable.command(threads).args(args), beside) {
        Ok((status, output)) => (how_it_ended(status, &output), output),
        Err(error) => (
            Ended::Crashed(format!("could not be run: {error}")),
            String::new(),
        ),
    };
    Ran {
        executable,
        ended,
        output,
    }
}

fn output_of(command: &mut Command, beside: &Path) -> std::io::Result<(ExitStatus, String)> {
    let file = tempfile::tempfile_in(beside)?;
    let status = command
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file.try_clone()?)
        .status()?;
    Ok((status, written_to(&file)?))
}

fn written_to(file: &File) -> std::io::Result<String> {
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

    fn exited(code: i32) -> ExitStatus {
        ExitStatus::from_raw(code << 8)
    }

    #[test]
    fn the_pool_has_no_more_threads_than_cores() {
        let shape = |cores| {
            let Shape { at_once, threads } = Shape::of(cores);
            (at_once, threads)
        };
        assert_eq!(
            [1, 2, 4, 16, 24, 64].map(shape),
            [(1, 1), (1, 2), (2, 2), (8, 2), (8, 3), (8, 8)]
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
