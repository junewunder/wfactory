use std::ops::RangeInclusive;

use crate::excerpt::Excerpt;
use crate::frames::where_a_test_failed;
use crate::runs::Run;
use crate::{Counted, Failure, Found, Place, Shown};

const RULE: char = '⎯';
const RESULT_MARKS: [&str; 5] = [" ✓ ", " ❯ ", " × ", " ↓ ", " □ "];

#[derive(Clone, Default)]
pub struct Vitest {
    at: At,
    failures: Vec<Shown>,
    printed_by_tests: Vec<RangeInclusive<usize>>,
    counted_files: bool,
    counted: Option<Counted>,
}

#[derive(Clone, Default)]
enum At {
    #[default]
    Progress,
    PrintedByATest {
        first_line: usize,
        last_line: usize,
    },
    BeforeAFailure,
    Failure(Block),
}

#[derive(Clone)]
struct Title {
    name: String,
    file: Option<String>,
    package: Option<String>,
}

#[derive(Clone)]
struct Block {
    titles: Vec<Title>,
    first_line: usize,
    last_line: usize,
    message: Excerpt,
    frames: Vec<Place>,
}

impl Title {
    fn after_fail(line: &str) -> Option<Title> {
        let after = line.strip_prefix(" FAIL  ")?.trim_end();
        let (package, titled) = if let Some(labelled) = after.strip_prefix('|') {
            let (label, titled) = labelled.split_once("| ")?;
            (Some(label), titled)
        } else if let Some(labelled) = after.strip_prefix(' ') {
            let (label, titled) = labelled.split_once("  ")?;
            (Some(label), titled)
        } else {
            (None, after)
        };
        let titled = titled.trim();
        let name = titled
            .strip_suffix(" ]")
            .and_then(|suite| suite.split_once(" [ "))
            .map_or(titled, |(suite, _)| suite);
        let file = name.split(" > ").next().unwrap_or(name);
        Some(Title {
            name: name.to_owned(),
            file: Some(file.to_owned()),
            package: package.map(str::to_owned),
        })
    }
}

impl Block {
    fn titled(title: Title, number: usize) -> Block {
        Block {
            titles: vec![title],
            first_line: number,
            last_line: number,
            message: Excerpt::default(),
            frames: Vec::new(),
        }
    }

    fn goes_on(&mut self, number: usize, line: &str) {
        self.last_line = number;
        if self.message.is_empty()
            && let Some(title) = Title::after_fail(line)
        {
            self.titles.push(title);
        } else if let Some(frame) = line.strip_prefix(" ❯ ") {
            self.frames.extend(self.place_in(frame));
        } else if self.frames.is_empty() {
            self.message.push(line);
        }
    }

    fn place_in(&self, frame: &str) -> Option<Place> {
        let mut place = Place::parse(frame)?;
        let of_a_test = self
            .titles
            .iter()
            .filter_map(|title| title.file.as_ref())
            .find(|file| place.file.ends_with(&format!(" {file}")) || place.file == **file);
        if let Some(file) = of_a_test {
            place.file.clone_from(file);
        } else if let Some((_function, file)) = place.file.rsplit_once(' ') {
            place.file = file.to_owned();
        }
        Some(place)
    }

    fn into_failures(self) -> impl Iterator<Item = Shown> {
        let message = self.message.into_lines();
        let on = self.first_line..=self.last_line;
        let frames = self.frames;
        self.titles.into_iter().map(move |title| {
            let failure = Failure {
                at: where_a_test_failed(title.file.as_deref(), &frames),
                name: title.name,
                package: title.package,
                message: message.clone(),
            };
            Shown::of_a_test(on.clone(), title.file, failure)
        })
    }
}

fn title_on_a_rule(line: &str) -> Option<&str> {
    let ruled = line.trim();
    (ruled.starts_with(RULE) && ruled.ends_with(RULE)).then(|| ruled.trim_matches(RULE).trim())
}

fn is_a_place_in_the_count(title: &str) -> bool {
    title
        .strip_prefix('[')
        .and_then(|title| title.strip_suffix(']'))
        .and_then(|title| title.split_once('/'))
        .is_some_and(|(at, of)| at.parse::<u32>().is_ok() && of.parse::<u32>().is_ok())
}

fn tests_counted(number: usize, counts: &str) -> Counted {
    let counts = counts
        .rsplit_once(" (")
        .map_or(counts, |(counts, _)| counts);
    Counted::from_words(
        number,
        counts.split(" | "),
        &["passed", "failed"],
        &["skipped", "todo"],
    )
}

impl Vitest {
    fn now(&mut self, next: At) {
        match std::mem::replace(&mut self.at, next) {
            At::Progress | At::BeforeAFailure => {}
            At::PrintedByATest {
                first_line,
                last_line,
            } => self.printed_by_tests.push(first_line..=last_line),
            At::Failure(block) => self.failures.extend(block.into_failures()),
        }
    }

    fn ruled(&mut self, number: usize, title: &str) {
        if is_a_place_in_the_count(title) || title.starts_with("Failed ") {
            self.now(At::BeforeAFailure);
        } else if title.is_empty() || title == "Unhandled Errors" {
            self.now(At::Progress);
        } else if title.starts_with("Unhandled ") || title.starts_with("Uncaught ") {
            let title = Title {
                name: title.to_owned(),
                file: None,
                package: None,
            };
            self.now(At::Failure(Block::titled(title, number)));
        }
    }
}

impl Run for Vitest {
    const PRINTS_ALL_BETWEEN_ITS_ENDS: bool = false;

    fn begun_by(line: &str) -> Option<Vitest> {
        line.strip_prefix(" RUN  v")
            .is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
            .then(Vitest::default)
    }

    fn ends_with(&mut self, number: usize, line: &str) -> bool {
        if let Some(title) = title_on_a_rule(line) {
            self.ruled(number, title);
            return false;
        }
        if line.starts_with("stdout | ") || line.starts_with("stderr | ") {
            self.now(At::PrintedByATest {
                first_line: number,
                last_line: number,
            });
            return false;
        }
        let summed = line.trim_start();
        if line.starts_with(" Test Files  ") {
            self.now(At::Progress);
            self.counted_files = true;
        } else if self.counted_files && self.counted.is_none() {
            self.counted = summed
                .strip_prefix("Tests  ")
                .map(|counts| tests_counted(number, counts));
        } else if self.counted.is_some() && summed.starts_with("Duration  ") {
            return true;
        }
        match &mut self.at {
            At::Progress => {}
            At::PrintedByATest { last_line, .. } => {
                if RESULT_MARKS.iter().any(|mark| line.starts_with(mark)) {
                    self.now(At::Progress);
                } else {
                    *last_line = number;
                }
            }
            At::BeforeAFailure => {
                if let Some(title) = Title::after_fail(line) {
                    self.now(At::Failure(Block::titled(title, number)));
                } else if !line.trim().is_empty() {
                    self.now(At::Progress);
                }
            }
            At::Failure(block) => block.goes_on(number, line),
        }
        false
    }

    fn is_reading_a_failure(&self) -> bool {
        matches!(self.at, At::Failure(_))
    }

    fn found(mut self) -> Option<Found> {
        self.now(At::Progress);
        let recognised = !self.failures.is_empty()
            || self.counted.is_some()
            || !self.printed_by_tests.is_empty();
        recognised.then(|| Found {
            failures: self.failures,
            printed_by_passing_tests: self.printed_by_tests,
            counted: self.counted.into_iter().collect(),
            ..Found::default()
        })
    }
}
