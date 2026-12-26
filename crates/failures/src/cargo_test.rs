use std::collections::HashSet;

use crate::excerpt::Excerpt;
use crate::{Counted, Failure, Format, Found, FoundIn, Named, Place, Shown};

const AFTER_THE_NAME: [&str; 3] = [" - should panic", " - compile fail", " - compile"];
const RUNNING_LONG: &str = " has been running for over ";
const LIST_OF_FAILURES: &str = "failures:";
const BUILD_HASH_CHARS: usize = 16;
const LIST_OF_SUCCESSES: &str = "successes:";
const NOT_FROM_THE_PANIC: [&str; 3] = [
    "note: run with `RUST_BACKTRACE",
    "stack backtrace:",
    "error: test failed, to rerun pass ",
];

#[derive(Clone, Default)]
pub struct CargoTest {
    recognised: bool,
    binaries: usize,
    binary: Binary,
    section: Section,
    failed: Vec<Failed>,
    printed_by_passing_tests: Vec<std::ops::RangeInclusive<usize>>,
    started_and_not_finished: Vec<Named>,
    stopped_without_a_name: u64,
    ran: u64,
    skipped: u64,
    a_binary_gave_no_totals: bool,
    failed_without_a_name: u64,
    passed: Vec<Named>,
    ignored: Vec<Named>,
    binaries_run: Vec<String>,
    ran_every_test: Vec<String>,
}

#[derive(Clone, Default)]
struct Binary {
    id: String,
    title: Option<String>,
    lists_tests: bool,
    finished: u64,
    ignored: u64,
    failed: Vec<String>,
    named_as_failed: HashSet<String>,
    begun_on_an_open_line: Option<String>,
    running_long: Vec<String>,
    panics: Vec<Panic>,
    reads_a_panic: bool,
    crashed: bool,
}

#[derive(Clone, Default)]
enum Section {
    #[default]
    Progress,
    PassedOutput {
        begins_on: usize,
        names_follow: bool,
    },
    Output(FailedOutputs),
    FailedNames {
        names: Vec<Listed>,
        read: Option<FailedOutputs>,
    },
}

#[derive(Clone)]
struct Listed {
    on: usize,
    name: String,
}

#[derive(Clone)]
struct Failed {
    binary: String,
    found_in: FoundIn,
    name: String,
    on: Vec<std::ops::RangeInclusive<usize>>,
    said: Option<Said>,
}

#[derive(Clone, Default)]
struct Said {
    at: Option<Place>,
    message: Excerpt,
}

#[derive(Clone)]
struct Panic {
    thread: String,
    during: Option<String>,
    said: Said,
}

impl Panic {
    fn begins(line: &str) -> Option<Panic> {
        let (who, at) = line.strip_prefix("thread '")?.split_once(" panicked at ")?;
        let thread = who
            .strip_suffix('\'')
            .or_else(|| who.rsplit_once("' (").map(|(thread, _)| thread))?;
        let mut message = Excerpt::default();
        let place = if at.starts_with('\'') {
            let (said, place) = at.rsplit_once(", ").unwrap_or((at, ""));
            message.push(said);
            place
        } else {
            at
        };
        Some(Panic {
            thread: thread.to_owned(),
            during: None,
            said: Said {
                at: Place::parse(place),
                message,
            },
        })
    }
}

#[derive(Default)]
pub struct FirstPanic {
    panic: Option<Panic>,
    message_ended: bool,
}

impl FirstPanic {
    pub fn line(&mut self, line: &str) {
        match &mut self.panic {
            None => self.panic = Panic::begins(line),
            Some(_) if self.message_ended => {}
            Some(panic) => {
                self.message_ended = is_not_from_the_panic(line) || Panic::begins(line).is_some();
                if !self.message_ended {
                    panic.said.message.push(line);
                }
            }
        }
    }

    pub fn into_failure(self) -> Option<Failure> {
        self.panic.map(|panic| Failure {
            name: format!("thread '{}' panicked", panic.thread),
            package: None,
            at: panic.said.at,
            message: panic.said.message.into_lines(),
        })
    }
}

#[derive(Clone)]
struct CapturedOutput {
    name: String,
    first_line: usize,
    last_line: usize,
    beginning: Excerpt,
    before_any_reason: Excerpt,
    returned_error: Option<Excerpt>,
    panics: Vec<Panic>,
    reading: Reading,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    Beginning,
    ReturnedError,
    LastPanic,
    Backtrace,
}

impl CapturedOutput {
    fn of(name: &str, number: usize) -> CapturedOutput {
        CapturedOutput {
            name: name.to_owned(),
            first_line: number,
            last_line: number,
            beginning: Excerpt::default(),
            before_any_reason: Excerpt::default(),
            returned_error: None,
            panics: Vec::new(),
            reading: Reading::Beginning,
        }
    }

    fn goes_on(&mut self, number: usize, line: &str) {
        self.last_line = number;
        self.beginning.push(line);
        if let Some(panic) = Panic::begins(line) {
            self.panicked(panic);
            self.reading = Reading::LastPanic;
            return;
        }
        if is_not_from_the_panic(line) {
            self.reading = Reading::Backtrace;
        } else if line.starts_with("Error: ") {
            self.returned_error = Some(Excerpt::default());
            self.reading = Reading::ReturnedError;
        }
        if let Some(message) = self.message_being_read() {
            message.push(line);
        }
    }

    fn panicked(&mut self, panic: Panic) {
        self.panics.retain(|before| before.thread != panic.thread);
        self.panics.push(panic);
    }

    fn message_being_read(&mut self) -> Option<&mut Excerpt> {
        match self.reading {
            Reading::Beginning => Some(&mut self.before_any_reason),
            Reading::ReturnedError => self.returned_error.as_mut(),
            Reading::LastPanic => self.panics.last_mut().map(|panic| &mut panic.said.message),
            Reading::Backtrace => None,
        }
    }

    fn quoted(&mut self, quoted: CapturedOutput) {
        self.goes_on(quoted.first_line, &header_of_captured_output(&quoted.name));
        self.last_line = quoted.last_line;
        self.beginning.extend(quoted.beginning);
        if let Some(message) = self.message_being_read() {
            message.extend(quoted.before_any_reason);
        }
        for panic in quoted.panics {
            self.panicked(panic);
        }
        if quoted.returned_error.is_some() {
            self.returned_error = quoted.returned_error;
        }
        if quoted.reading != Reading::Beginning {
            self.reading = quoted.reading;
        }
    }

    fn said(mut self) -> Said {
        let without_a_place = |message| Said { at: None, message };
        let of_the_test = [self.name.as_str(), "main"]
            .iter()
            .find_map(|thread| self.panics.iter().position(|panic| panic.thread == *thread));
        if let Some(own) = of_the_test {
            return self.panics.swap_remove(own).said;
        }
        self.returned_error
            .map(without_a_place)
            .or(self.panics.pop().map(|panic| panic.said))
            .unwrap_or(without_a_place(self.beginning))
    }
}

#[derive(Clone)]
struct FailedOutputs {
    first: CapturedOutput,
    later_or_quoted: Vec<CapturedOutput>,
    list: Option<PossibleClosingList>,
}

#[derive(Clone)]
struct PossibleClosingList {
    begins_on: usize,
    names: Vec<Listed>,
}

impl FailedOutputs {
    fn beginning_with(first: CapturedOutput) -> FailedOutputs {
        FailedOutputs {
            first,
            later_or_quoted: Vec::new(),
            list: None,
        }
    }

    fn names_of_the_closing_list_at(&mut self, number: usize, line: &str) -> Option<Vec<Listed>> {
        if let Some(list) = &mut self.list
            && let Some(name) = listed_name(line)
        {
            list.names.push(Listed {
                on: number,
                name: name.to_owned(),
            });
            return (name == self.first.name)
                .then(|| self.list.take())
                .flatten()
                .map(|list| list.names);
        }
        self.list_was_quoted();
        if line.trim_end() == LIST_OF_FAILURES {
            self.list = Some(PossibleClosingList {
                begins_on: number,
                names: Vec::new(),
            });
        } else if let Some(name) = captured_output_of(line) {
            self.later_or_quoted.push(CapturedOutput::of(name, number));
        } else {
            self.last().goes_on(number, line);
        }
        None
    }

    fn last(&mut self) -> &mut CapturedOutput {
        self.later_or_quoted.last_mut().unwrap_or(&mut self.first)
    }

    fn list_was_quoted(&mut self) {
        if let Some(list) = self.list.take() {
            let output = self.last();
            output.goes_on(list.begins_on, LIST_OF_FAILURES);
            for Listed { on, name } in list.names {
                output.goes_on(on, &format!("    {name}"));
            }
        }
    }

    fn of_tests(mut self, has_failed: impl Fn(&str) -> bool) -> Vec<CapturedOutput> {
        self.list_was_quoted();
        let mut before = Vec::new();
        let mut current = self.first;
        let mut seen = HashSet::from([current.name.clone()]);
        for output in self.later_or_quoted {
            if has_failed(&output.name) && seen.insert(output.name.clone()) {
                before.push(std::mem::replace(&mut current, output));
            } else {
                current.quoted(output);
            }
        }
        before.push(current);
        before
    }
}

fn is_not_from_the_panic(line: &str) -> bool {
    NOT_FROM_THE_PANIC
        .iter()
        .any(|begins| line.starts_with(begins))
}

fn captured_output_of(line: &str) -> Option<&str> {
    line.trim_end()
        .strip_prefix("---- ")?
        .strip_suffix(" stdout ----")
}

fn header_of_captured_output(name: &str) -> String {
    format!("---- {name} stdout ----")
}

fn listed_name(line: &str) -> Option<&str> {
    line.strip_prefix("    ")
        .map(str::trim_end)
        .filter(|name| !name.is_empty() && !name.starts_with(' '))
}

fn title_of_a_binary(line: &str) -> Option<&str> {
    let title = line
        .trim()
        .strip_prefix("Running ")
        .filter(|title| title.ends_with(')') && title.contains(" ("));
    title
        .or_else(|| line.trim().starts_with("Doc-tests ").then(|| line.trim()))
        .filter(|_| line.starts_with(' '))
}

fn lists_tests(line: &str) -> bool {
    line.trim_end()
        .strip_prefix("running ")
        .and_then(|counted| counted.split_once(' '))
        .is_some_and(|(count, what)| {
            count.parse::<u64>().is_ok() && ["test", "tests"].contains(&what)
        })
}

struct Totals {
    ran: u64,
    ignored: Option<u64>,
    filtered_out: Option<u64>,
    tests_failed: u64,
    failed: bool,
}

fn totals(line: &str) -> Option<Totals> {
    let (verdict, counts) = line.strip_prefix("test result: ")?.split_once(". ")?;
    let count_of = |wanted: &str| {
        counts
            .split("; ")
            .filter_map(|count| count.split_once(' '))
            .find(|(_, what)| what.trim_end() == wanted)
            .and_then(|(count, _)| count.parse::<u64>().ok())
    };
    Some(Totals {
        ran: ["passed", "failed", "measured"]
            .into_iter()
            .filter_map(count_of)
            .sum(),
        ignored: count_of("ignored"),
        filtered_out: count_of("filtered out"),
        tests_failed: count_of("failed").unwrap_or(0),
        failed: verdict == "FAILED",
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Failed,
    Passed,
    Ignored,
}

impl Verdict {
    fn begins(said: &str) -> Option<Verdict> {
        let word = said.split([' ', ',']).next()?;
        Some(match word {
            "FAILED" => Verdict::Failed,
            "ok" | "bench:" => Verdict::Passed,
            "ignored" => Verdict::Ignored,
            _ => return None,
        })
    }

    fn alone_on(line: &str) -> Option<Verdict> {
        let (word, time) = line.trim_end().split_once(' ').unwrap_or((line, "<"));
        Verdict::begins(word.trim_end()).filter(|_| time.starts_with('<'))
    }
}

fn progress_of(line: &str) -> Option<(&str, Option<Verdict>)> {
    let (name, said) = line.strip_prefix("test ")?.split_once(" ... ")?;
    let name = AFTER_THE_NAME
        .iter()
        .find_map(|after| name.strip_suffix(after))
        .unwrap_or(name);
    Some((name, Verdict::begins(said)))
}

fn running_long(line: &str) -> Option<&str> {
    let (name, _) = line.strip_prefix("test ")?.split_once(RUNNING_LONG)?;
    Some(name)
}

fn without_what_differs_between_builds(title: &str) -> String {
    let Some((what, program)) = title
        .strip_suffix(')')
        .and_then(|title| title.rsplit_once(" ("))
    else {
        return title.to_owned();
    };
    let file = program.rsplit('/').next().unwrap_or(program);
    let named = match file.rsplit_once('-') {
        Some((named, hash)) if is_a_build_hash(hash) => named,
        _ => file,
    };
    format!("{what} ({named})")
}

fn is_a_build_hash(text: &str) -> bool {
    text.len() == BUILD_HASH_CHARS && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl Binary {
    fn tests_in(&self) -> FoundIn {
        FoundIn::Test {
            binary: self
                .title
                .as_deref()
                .map(without_what_differs_between_builds),
        }
    }
}

impl CargoTest {
    fn begin_binary(&mut self, title: Option<&str>) {
        self.end_binary();
        self.binaries += 1;
        self.binary.id = title.map_or_else(|| format!("#{}", self.binaries), str::to_owned);
        self.binary.title = title.map(str::to_owned);
    }

    fn end_binary(&mut self) {
        self.end_binary_with(None);
    }

    fn end_binary_with(&mut self, totals: Option<&Totals>) {
        let binary = std::mem::take(&mut self.binary);
        let tests_in = binary.tests_in();
        for panic in binary.panics {
            let Panic {
                thread,
                during,
                said,
            } = panic;
            let silent = self.failed.iter_mut().find(|failed| {
                failed.binary == binary.id
                    && failed.said.is_none()
                    && (failed.name == thread || Some(&failed.name) == during.as_ref())
            });
            if let Some(failed) = silent {
                failed.said = Some(said);
            }
        }
        let title = binary
            .title
            .as_deref()
            .map(without_what_differs_between_builds);
        self.binaries_run.extend(title.clone());
        match totals {
            Some(totals) => {
                self.ran += totals.ran;
                self.skipped += totals.ignored.unwrap_or(binary.ignored);
                let named = u64::try_from(binary.named_as_failed.len()).unwrap_or(u64::MAX);
                self.failed_without_a_name += totals.tests_failed.saturating_sub(named);
                let names_all_it_left_out =
                    totals.filtered_out == Some(0) && totals.ignored == Some(binary.ignored);
                self.ran_every_test
                    .extend(title.filter(|_| names_all_it_left_out));
            }
            None => {
                self.a_binary_gave_no_totals |= title.is_some() || binary.lists_tests;
                self.ran += binary.finished;
                self.skipped += binary.ignored;
                let names_where_it_stopped = binary.begun_on_an_open_line.is_some()
                    || (!binary.crashed && !binary.running_long.is_empty());
                let stopped = binary.crashed || binary.lists_tests;
                self.stopped_without_a_name += u64::from(stopped && !names_where_it_stopped);
                let running = binary.running_long.into_iter();
                self.started_and_not_finished.extend(
                    running
                        .chain(binary.begun_on_an_open_line)
                        .map(|name| Named {
                            name,
                            found_in: tests_in.clone(),
                        }),
                );
            }
        }
    }

    fn failed(&mut self, name: &str, on: std::ops::RangeInclusive<usize>, said: Option<Said>) {
        self.binary.named_as_failed.insert(name.to_owned());
        let known = self
            .failed
            .iter_mut()
            .find(|failed| failed.binary == self.binary.id && failed.name == name);
        match known {
            Some(known) => {
                if let Some(said) = said {
                    if known.said.is_none() {
                        known.on.clear();
                        known.said = Some(said);
                    }
                    known.on.push(on);
                }
            }
            None => self.failed.push(Failed {
                binary: self.binary.id.clone(),
                found_in: self.binary.tests_in(),
                name: name.to_owned(),
                on: vec![on],
                said,
            }),
        }
    }

    fn finished(&mut self, number: usize, name: &str, verdict: Verdict) {
        self.binary.running_long.retain(|long| long != name);
        let named = Named {
            name: name.to_owned(),
            found_in: self.binary.tests_in(),
        };
        match verdict {
            Verdict::Ignored => {
                self.binary.ignored += 1;
                self.ignored.push(named);
            }
            Verdict::Passed => {
                self.binary.finished += 1;
                self.passed.push(named);
            }
            Verdict::Failed => {
                self.binary.finished += 1;
                self.recognised = true;
                self.binary.failed.push(name.to_owned());
                self.failed(name, number..=number, None);
            }
        }
    }

    fn crashed(&mut self, number: usize, line: &str) {
        self.recognised = true;
        self.binary.crashed = true;
        let name = self
            .binary
            .title
            .as_deref()
            .and_then(|title| title.rsplit_once(" ("))
            .map_or("the test binary", |(title, _)| title)
            .to_owned();
        let mut said = self
            .binary
            .panics
            .pop()
            .map_or_else(Said::default, |panic| panic.said);
        said.message.push(line.trim());
        self.failed(&name, number..=number, Some(said));
    }

    fn end_section(&mut self) -> Vec<Listed> {
        let (names, read) = match std::mem::take(&mut self.section) {
            Section::Progress | Section::PassedOutput { .. } => return Vec::new(),
            Section::Output(read) => (Vec::new(), Some(read)),
            Section::FailedNames { names, read } => (names, read),
        };
        let known: HashSet<&str> = names
            .iter()
            .map(|listed| listed.name.as_str())
            .chain(self.binary.failed.iter().map(String::as_str))
            .collect();
        let outputs = read.map_or_else(Vec::new, |read| {
            read.of_tests(|name| known.is_empty() || known.contains(name))
        });
        for output in outputs {
            let on = output.first_line..=output.last_line;
            let name = output.name.clone();
            self.failed(&name, on, Some(output.said()));
        }
        names
    }

    fn progress(&mut self, number: usize, line: &str) {
        if let Some(title) = title_of_a_binary(line) {
            self.begin_binary(Some(title));
        } else if lists_tests(line) {
            self.recognised = true;
            if self.binary.title.is_none() || self.binary.lists_tests {
                self.begin_binary(None);
            }
            self.binary.lists_tests = true;
        } else if let Some((name, verdict)) = progress_of(line) {
            self.binary.reads_a_panic = false;
            match verdict {
                Some(verdict) => self.finished(number, name, verdict),
                None if self.binary.lists_tests => {
                    let before = self.binary.begun_on_an_open_line.replace(name.to_owned());
                    self.binary.finished += u64::from(before.is_some());
                }
                None => {}
            }
        } else if let Some(name) = running_long(line).filter(|_| self.binary.lists_tests) {
            self.binary.running_long.push(name.to_owned());
        } else if let Some(verdict) = Verdict::alone_on(line)
            && let Some(name) = self.binary.begun_on_an_open_line.take()
        {
            self.binary.reads_a_panic = false;
            self.finished(number, &name, verdict);
        } else if line
            .trim_start()
            .starts_with("process didn't exit successfully: `")
            && (self.binary.title.is_some() || self.binary.lists_tests)
        {
            self.crashed(number, line);
        } else if let Some(mut panic) = Panic::begins(line) {
            panic.during.clone_from(&self.binary.begun_on_an_open_line);
            self.binary.panics.push(panic);
            self.binary.reads_a_panic = true;
        } else if is_not_from_the_panic(line) {
            self.binary.reads_a_panic = false;
        } else if self.binary.reads_a_panic
            && let Some(panic) = self.binary.panics.last_mut()
        {
            panic.said.message.push(line);
        }
    }
}

impl Format for CargoTest {
    fn line(&mut self, number: usize, line: &str) {
        match &mut self.section {
            Section::Output(outputs) => {
                if let Some(names) = outputs.names_of_the_closing_list_at(number, line)
                    && let Section::Output(read) = std::mem::take(&mut self.section)
                {
                    self.section = Section::FailedNames {
                        names,
                        read: Some(read),
                    };
                }
                return;
            }
            Section::PassedOutput {
                begins_on,
                names_follow,
            } if !*names_follow => {
                if line.trim_end() == LIST_OF_SUCCESSES {
                    *names_follow = true;
                    self.printed_by_passing_tests.push(*begins_on..=number);
                }
                return;
            }
            Section::Progress | Section::PassedOutput { .. } | Section::FailedNames { .. } => {}
        }
        if let Some(totals) = totals(line) {
            self.recognised = true;
            let names = self.end_section();
            if totals.failed {
                for Listed { on, name } in names {
                    self.failed(&name, on..=on, None);
                }
            }
            self.end_binary_with(Some(&totals));
            return;
        }
        match line.trim_end() {
            LIST_OF_FAILURES => {
                self.end_section();
                self.section = Section::FailedNames {
                    names: Vec::new(),
                    read: None,
                };
                return;
            }
            LIST_OF_SUCCESSES => {
                self.end_section();
                self.section = Section::PassedOutput {
                    begins_on: number,
                    names_follow: false,
                };
                return;
            }
            _ => {}
        }
        if matches!(self.section, Section::PassedOutput { .. }) {
            return;
        }
        if let Some(name) = captured_output_of(line) {
            self.recognised = true;
            self.end_section();
            self.section = Section::Output(FailedOutputs::beginning_with(CapturedOutput::of(
                name, number,
            )));
            return;
        }
        if let Section::FailedNames { names, .. } = &mut self.section {
            if let Some(name) = listed_name(line) {
                names.push(Listed {
                    on: number,
                    name: name.to_owned(),
                });
                return;
            }
            if line.trim().is_empty() {
                return;
            }
            self.end_section();
        }
        self.progress(number, line);
    }

    fn is_reading_a_failure(&self) -> bool {
        matches!(
            self.section,
            Section::Output(_) | Section::FailedNames { .. }
        )
    }

    fn found_if_recognised(mut self: Box<Self>) -> Option<Found> {
        self.end_section();
        self.end_binary();
        self.recognised.then(|| Found {
            failures: self
                .failed
                .into_iter()
                .map(|failed| {
                    let said = failed.said.unwrap_or_default();
                    Shown {
                        on: failed.on,
                        found_in: failed.found_in,
                        failure: Failure {
                            name: failed.name,
                            package: None,
                            at: said.at,
                            message: said.message.into_lines(),
                        },
                    }
                })
                .collect(),
            printed_by_passing_tests: self.printed_by_passing_tests,
            started_and_not_finished: self.started_and_not_finished,
            stopped_without_a_name: self.stopped_without_a_name,
            counted: vec![Counted {
                on: None,
                ran: self.ran,
                skipped: self.skipped,
            }],
            failed_without_a_name: self.failed_without_a_name,
            a_binary_gave_no_totals: self.a_binary_gave_no_totals,
            passed: self.passed,
            ignored: self.ignored,
            binaries_run: self.binaries_run,
            ran_every_test: self.ran_every_test,
        })
    }
}
