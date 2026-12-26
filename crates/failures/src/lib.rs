mod annotations;
mod cargo_test;
mod clean;
mod eslint;
mod excerpt;
mod frames;
mod jest;
mod packages;
mod pytest;
mod reader;
mod results;
mod ruff;
mod runs;
mod rustc;
mod tsc;
mod verdict;
mod vitest;

use std::io::BufRead;
use std::ops::RangeInclusive;

pub use crate::clean::{lines_in, without_escapes};
pub use crate::excerpt::{MESSAGE_LINE_CHARS, MESSAGE_LINES};
use crate::reader::Reader;
pub use crate::reader::SoFar;
pub use crate::results::{AllThatFailed, Before, FoundIn, Named, Results, Told};
pub use crate::verdict::{Verdict, read_with_verdict, verdict};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub file: String,
    pub line: u32,
}

impl Place {
    fn parse(at: &str) -> Option<Place> {
        let mut from_the_end = at.trim().trim_end_matches(':').rsplitn(3, ':');
        let _column: u32 = from_the_end.next()?.parse().ok()?;
        let line = from_the_end.next()?.parse().ok()?;
        let file = from_the_end.next().filter(|file| !file.is_empty())?;
        Some(Place {
            file: file.to_owned(),
            line,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Failure {
    pub name: String,
    pub package: Option<String>,
    pub at: Option<Place>,
    pub message: Vec<String>,
}

impl Failure {
    pub fn name_with_its_package(&self) -> String {
        with_its_package(self.package.as_deref(), &self.name)
    }
}

fn with_its_package(package: Option<&str>, name: &str) -> String {
    match package {
        Some(package) => format!("{package}: {name}"),
        None => name.to_owned(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WhatFailed {
    pub failures: Vec<Failure>,
    pub started_and_not_finished: Vec<String>,
    pub tests_ran: Option<u64>,
    pub tests_skipped: u64,
}

#[derive(Clone)]
struct Shown {
    on: Vec<RangeInclusive<usize>>,
    found_in: FoundIn,
    failure: Failure,
}

impl Shown {
    fn of_a_test(on: RangeInclusive<usize>, file: Option<String>, failure: Failure) -> Shown {
        Shown {
            on: vec![on],
            found_in: FoundIn::Test { binary: file },
            failure,
        }
    }

    fn of_a_build(on: RangeInclusive<usize>, failure: Failure) -> Shown {
        Shown {
            on: vec![on],
            found_in: FoundIn::Build {
                file: failure.at.as_ref().map(|at| at.file.clone()),
            },
            failure,
        }
    }
}

#[derive(Clone)]
struct Counted {
    on: Option<usize>,
    ran: u64,
    skipped: u64,
}

impl Counted {
    fn from_words<'c>(
        on: usize,
        counts: impl Iterator<Item = &'c str>,
        ran: &[&str],
        skipped: &[&str],
    ) -> Counted {
        let mut counted = Counted {
            on: Some(on),
            ran: 0,
            skipped: 0,
        };
        for (count, what) in counts.filter_map(|count| count.trim().split_once(' ')) {
            let count = count.parse().unwrap_or(0);
            if ran.contains(&what) {
                counted.ran += count;
            } else if skipped.contains(&what) {
                counted.skipped += count;
            }
        }
        counted
    }
}

#[derive(Default)]
struct Found {
    failures: Vec<Shown>,
    failed_without_a_name: u64,
    printed_by_passing_tests: Vec<RangeInclusive<usize>>,
    started_and_not_finished: Vec<Named>,
    stopped_without_a_name: u64,
    counted: Vec<Counted>,
    a_binary_gave_no_totals: bool,
    passed: Vec<Named>,
    ignored: Vec<Named>,
    binaries_run: Vec<String>,
    ran_every_test: Vec<String>,
}

trait Format: CloneFormat + Send + Sync {
    fn line(&mut self, number: usize, line: &str);

    fn is_reading_a_failure(&self) -> bool;

    fn found_if_recognised(self: Box<Self>) -> Option<Found>;
}

trait CloneFormat {
    fn cloned(&self) -> Box<dyn Format>;
}

impl<F: Format + Clone + 'static> CloneFormat for F {
    fn cloned(&self) -> Box<dyn Format> {
        Box::new(self.clone())
    }
}

impl Clone for Box<dyn Format> {
    fn clone(&self) -> Self {
        (**self).cloned()
    }
}

fn formats() -> Vec<Box<dyn Format>> {
    vec![
        Box::new(cargo_test::CargoTest::default()),
        Box::new(runs::Runs::<pytest::Pytest>::default()),
        Box::new(runs::Runs::<vitest::Vitest>::default()),
        Box::new(jest::Jest::default()),
        Box::new(rustc::Rustc::default()),
        Box::new(tsc::Tsc::default()),
        Box::new(eslint::Eslint::default()),
        Box::new(ruff::Ruff::default()),
    ]
}

pub fn read(output: impl BufRead) -> std::io::Result<Option<WhatFailed>> {
    Ok(read_whole(output)?.map(|read| read.what_failed))
}

pub fn read_actions_log<'a>(messages: impl IntoIterator<Item = &'a str>) -> Option<WhatFailed> {
    let mut reader = Reader::of_an_actions_log();
    for message in messages {
        reader.message(message);
    }
    reader.into_whole().map(|read| read.what_failed)
}

pub fn all_that_failed_in_an_actions_log<'a>(
    messages: impl IntoIterator<Item = &'a str>,
) -> AllThatFailed {
    let mut reader = Reader::of_an_actions_log();
    for message in messages {
        reader.message(message);
    }
    reader
        .into_whole()
        .map_or_else(AllThatFailed::default, |read| AllThatFailed {
            failed: read.results.failed,
            not_finished: read.not_finished,
            without_a_name: read.failed_without_a_name + read.stopped_without_a_name,
        })
}

pub fn results(output: impl BufRead) -> std::io::Result<Option<Results>> {
    Ok(read_whole(output)?.map(|read| read.results))
}

pub fn tests_ran(output: impl BufRead) -> std::io::Result<Option<u64>> {
    Ok(read_whole(output)?.and_then(|read| {
        let ran = read.what_failed.tests_ran?;
        (ran > 0 || !read.a_binary_gave_no_totals).then_some(ran)
    }))
}

struct Whole {
    what_failed: WhatFailed,
    results: Results,
    a_binary_gave_no_totals: bool,
    failed_without_a_name: u64,
    not_finished: Vec<Named>,
    stopped_without_a_name: u64,
}

fn found_in(formats: Vec<Box<dyn Format>>) -> Vec<Found> {
    formats
        .into_iter()
        .filter_map(Format::found_if_recognised)
        .collect()
}

fn read_whole(output: impl BufRead) -> std::io::Result<Option<Whole>> {
    read_whole_and_see(output, |_| {})
}

fn read_whole_and_see(
    output: impl BufRead,
    mut sees: impl FnMut(&str),
) -> std::io::Result<Option<Whole>> {
    let mut reader = Reader::default();
    for raw in output.split(b'\n') {
        reader.raw_line(&raw?, &mut sees);
    }
    Ok(reader.into_whole())
}

pub fn first_error(output: impl BufRead) -> std::io::Result<Option<String>> {
    for raw in output.split(b'\n') {
        for line in clean::lines_in(&raw?) {
            let lower = line.to_lowercase();
            if lower.contains("error:") || lower.contains("error[") {
                return Ok(Some(line.trim().to_owned()));
            }
        }
    }
    Ok(None)
}

pub fn first_panic(output: impl BufRead) -> std::io::Result<Option<Failure>> {
    let mut first = cargo_test::FirstPanic::default();
    for raw in output.split(b'\n') {
        for line in clean::lines_in(&raw?) {
            first.line(&line);
        }
    }
    Ok(first.into_failure())
}

#[derive(Default)]
struct Together {
    recognised: bool,
    shown: Vec<Shown>,
    all: WhatFailed,
    results: Results,
    a_binary_gave_no_totals: bool,
    failed_without_a_name: u64,
    not_finished: Vec<Named>,
    stopped_without_a_name: u64,
}

impl Together {
    fn add(
        &mut self,
        package: Option<&str>,
        found: Vec<Found>,
        printed_around: &[RangeInclusive<usize>],
    ) -> Vec<RangeInclusive<usize>> {
        let mut printed = printed_around.to_vec();
        for format in found {
            self.recognised = true;
            let printed_by_a_test = |on: &RangeInclusive<usize>| {
                printed
                    .iter()
                    .any(|outer| outer.contains(on.start()) && outer.contains(on.end()))
            };
            for counted in format.counted {
                if !counted.on.is_some_and(|on| printed_by_a_test(&(on..=on))) {
                    *self.all.tests_ran.get_or_insert(0) += counted.ran;
                    self.all.tests_skipped += counted.skipped;
                }
            }
            let mut of_its_own: Vec<Shown> = format
                .failures
                .into_iter()
                .filter_map(|mut inner| {
                    inner.on.retain(|on| !printed_by_a_test(on));
                    (!inner.on.is_empty()).then_some(inner)
                })
                .collect();
            for shown in &mut of_its_own {
                if let Some(package) = package {
                    shown.failure.package = Some(package.to_owned());
                }
                printed.extend(shown.on.iter().cloned());
            }
            self.shown.extend(of_its_own);
            printed.extend(format.printed_by_passing_tests);
            for test in format.started_and_not_finished {
                self.not_finished.push(Named {
                    name: with_its_package(package, &test.name),
                    found_in: test.found_in,
                });
                self.all.started_and_not_finished.push(test.name);
            }
            self.stopped_without_a_name += format.stopped_without_a_name;
            self.failed_without_a_name += format.failed_without_a_name;
            self.a_binary_gave_no_totals |= format.a_binary_gave_no_totals;
            self.results.passed.extend(format.passed);
            self.results.ignored.extend(format.ignored);
            self.results.binaries_run.extend(format.binaries_run);
            self.results.ran_every_test.extend(format.ran_every_test);
        }
        printed
    }

    fn into_whole(mut self) -> Option<Whole> {
        self.shown
            .sort_by_key(|shown| shown.on.first().map(|on| *on.start()));
        for Shown {
            found_in, failure, ..
        } in self.shown
        {
            self.results.failed.push(Named {
                name: failure.name_with_its_package(),
                found_in,
            });
            self.all.failures.push(failure);
        }
        self.recognised.then_some(Whole {
            what_failed: self.all,
            results: self.results,
            a_binary_gave_no_totals: self.a_binary_gave_no_totals,
            failed_without_a_name: self.failed_without_a_name,
            not_finished: self.not_finished,
            stopped_without_a_name: self.stopped_without_a_name,
        })
    }
}
