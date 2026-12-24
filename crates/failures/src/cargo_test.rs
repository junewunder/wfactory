use crate::excerpt::Excerpt;
use crate::{Failure, Format, Found, Place, Shown};

const AFTER_THE_NAME: [&str; 3] = [" - should panic", " - compile fail", " - compile"];
const RUNNING_LONG: &str = " has been running for over ";
const NOT_FROM_THE_PANIC: [&str; 3] = [
    "note: run with `RUST_BACKTRACE",
    "stack backtrace:",
    "error: test failed, to rerun pass ",
];

#[derive(Default)]
pub struct CargoTest {
    recognised: bool,
    binaries: usize,
    binary: Binary,
    section: Section,
    failed: Vec<Failed>,
    started_and_not_finished: Vec<String>,
    ran: u64,
}

#[derive(Default)]
struct Binary {
    id: String,
    title: Option<String>,
    lists_tests: bool,
    finished: u64,
    begun_on_an_open_line: Option<String>,
    running_long: Vec<String>,
    panics: Vec<Panic>,
    reads_a_panic: bool,
}

#[derive(Default)]
enum Section {
    #[default]
    Progress,
    PassedOutput,
    Output(CapturedOutput),
    FailedNames(Vec<(usize, String)>),
}

struct Failed {
    binary: String,
    name: String,
    on: std::ops::RangeInclusive<usize>,
    said: Option<Said>,
}

#[derive(Default)]
struct Said {
    at: Option<Place>,
    message: Excerpt,
}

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

struct CapturedOutput {
    name: String,
    first_line: usize,
    last_line: usize,
    beginning: Excerpt,
    returned_error: Option<Excerpt>,
    own_panic: Option<Said>,
    other_panic: Option<Said>,
    reading: Reading,
}

#[derive(Clone, Copy)]
enum Reading {
    Beginning,
    ReturnedError,
    OwnPanic,
    OtherPanic,
    Backtrace,
}

impl CapturedOutput {
    fn of(name: &str, number: usize) -> CapturedOutput {
        CapturedOutput {
            name: name.to_owned(),
            first_line: number,
            last_line: number,
            beginning: Excerpt::default(),
            returned_error: None,
            own_panic: None,
            other_panic: None,
            reading: Reading::Beginning,
        }
    }

    fn goes_on(&mut self, number: usize, line: &str) {
        self.last_line = number;
        self.beginning.push(line);
        if let Some(panic) = Panic::begins(line) {
            if panic.thread == self.name || panic.thread == "main" {
                self.own_panic = Some(panic.said);
                self.reading = Reading::OwnPanic;
            } else {
                self.other_panic = Some(panic.said);
                self.reading = Reading::OtherPanic;
            }
            return;
        }
        if is_not_from_the_panic(line) {
            self.reading = Reading::Backtrace;
        } else if line.starts_with("Error: ") {
            self.returned_error = Some(Excerpt::default());
            self.reading = Reading::ReturnedError;
        }
        let message = match self.reading {
            Reading::Beginning | Reading::Backtrace => None,
            Reading::ReturnedError => self.returned_error.as_mut(),
            Reading::OwnPanic => self.own_panic.as_mut().map(|said| &mut said.message),
            Reading::OtherPanic => self.other_panic.as_mut().map(|said| &mut said.message),
        };
        if let Some(message) = message {
            message.push(line);
        }
    }

    fn said(self) -> Said {
        let without_a_place = |message| Said { at: None, message };
        self.own_panic
            .or(self.returned_error.map(without_a_place))
            .or(self.other_panic)
            .unwrap_or(without_a_place(self.beginning))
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
    failed: bool,
}

fn totals(line: &str) -> Option<Totals> {
    let (verdict, counts) = line.strip_prefix("test result: ")?.split_once(". ")?;
    let ran = counts
        .split("; ")
        .filter_map(|count| count.split_once(' '))
        .filter(|(_, what)| ["passed", "failed", "measured"].contains(what))
        .filter_map(|(count, _)| count.parse::<u64>().ok())
        .sum();
    Some(Totals {
        ran,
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
        match totals {
            Some(totals) => self.ran += totals.ran,
            None => {
                self.ran += binary.finished;
                self.started_and_not_finished.extend(binary.running_long);
                self.started_and_not_finished
                    .extend(binary.begun_on_an_open_line);
            }
        }
    }

    fn failed(&mut self, name: &str, on: std::ops::RangeInclusive<usize>, said: Option<Said>) {
        let known = self
            .failed
            .iter_mut()
            .find(|failed| failed.binary == self.binary.id && failed.name == name);
        match known {
            Some(known) if known.said.is_none() && said.is_some() => {
                known.on = on;
                known.said = said;
            }
            Some(_) => {}
            None => self.failed.push(Failed {
                binary: self.binary.id.clone(),
                name: name.to_owned(),
                on,
                said,
            }),
        }
    }

    fn finished(&mut self, number: usize, name: &str, verdict: Verdict) {
        self.binary.running_long.retain(|long| long != name);
        if verdict != Verdict::Ignored {
            self.binary.finished += 1;
        }
        if verdict == Verdict::Failed {
            self.recognised = true;
            self.failed(name, number..=number, None);
        }
    }

    fn crashed(&mut self, number: usize, line: &str) {
        self.recognised = true;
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

    fn end_section(&mut self) {
        if let Section::Output(output) = std::mem::take(&mut self.section) {
            let on = output.first_line..=output.last_line;
            let name = output.name.clone();
            self.failed(&name, on, Some(output.said()));
        }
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
        if !matches!(self.section, Section::Output(_))
            && let Some(totals) = totals(line)
        {
            self.recognised = true;
            if let Section::FailedNames(names) = &mut self.section
                && totals.failed
            {
                for (on, name) in std::mem::take(names) {
                    self.failed(&name, on..=on, None);
                }
            }
            self.end_section();
            self.end_binary_with(Some(&totals));
            return;
        }
        match line.trim_end() {
            "failures:" => {
                self.end_section();
                self.section = Section::FailedNames(Vec::new());
                return;
            }
            "successes:" => {
                self.end_section();
                self.section = Section::PassedOutput;
                return;
            }
            _ => {}
        }
        if matches!(self.section, Section::PassedOutput) {
            return;
        }
        if let Some(name) = captured_output_of(line) {
            self.recognised = true;
            self.end_section();
            self.section = Section::Output(CapturedOutput::of(name, number));
            return;
        }
        match &mut self.section {
            Section::Output(output) => output.goes_on(number, line),
            Section::FailedNames(names) => {
                if let Some(name) = line.strip_prefix("    ") {
                    names.push((number, name.trim_end().to_owned()));
                } else if !line.trim().is_empty() {
                    self.section = Section::Progress;
                    self.progress(number, line);
                }
            }
            Section::Progress | Section::PassedOutput => self.progress(number, line),
        }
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
                        failure: Failure {
                            name: failed.name,
                            at: said.at,
                            message: said.message.into_lines(),
                        },
                    }
                })
                .collect(),
            started_and_not_finished: self.started_and_not_finished,
            tests_ran: Some(self.ran),
        })
    }
}
