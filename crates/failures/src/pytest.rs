use crate::excerpt::Excerpt;
use crate::frames::where_a_test_failed;
use crate::runs::Run;
use crate::{Counted, Failure, Found, FoundIn, Place, Shown};

const RAN: [&str; 4] = ["passed", "failed", "xfailed", "xpassed"];
const SKIPPED: [&str; 1] = ["skipped"];
const OTHER_COUNTS: [&str; 5] = ["error", "errors", "deselected", "warning", "warnings"];
const ANOTHER_EXCEPTION_FOLLOWS: [&str; 2] = [
    "During handling of the above exception, another exception occurred:",
    "The above exception was the direct cause of the following exception:",
];

#[derive(Default)]
pub struct Pytest {
    section: Section,
    blocks: Vec<Block>,
    listed: Vec<Listed>,
    lists_failures: bool,
    counted: Option<Counted>,
}

#[derive(Default, PartialEq, Eq)]
enum Section {
    #[default]
    Other,
    Failures,
    Summary,
}

struct Block {
    heading: String,
    first_line: usize,
    last_line: usize,
    message: Excerpt,
    indent: Option<usize>,
    frames: Vec<Place>,
    is_past_the_traceback: bool,
}

struct Listed {
    on: usize,
    is_an_error: bool,
    name: String,
    file: String,
    headings: [String; 2],
    reason: Option<String>,
}

fn banner(line: &str, drawn: char) -> Option<&str> {
    let line = line.trim_end();
    let inner = line.trim_matches(drawn);
    (line.starts_with(drawn)
        && line.ends_with(drawn)
        && inner.starts_with(' ')
        && inner.ends_with(' '))
    .then(|| inner.trim())
    .filter(|title| !title.trim_matches([drawn, ' ']).is_empty())
}

fn totals(number: usize, line: &str) -> Option<Counted> {
    let said = banner(line, '=').unwrap_or(line);
    let (counts, time) = said.rsplit_once(" in ")?;
    let (seconds, hundredths) = time.split('s').next()?.split_once('.')?;
    seconds.parse::<u64>().ok()?;
    hundredths.parse::<u64>().ok()?;
    let is_a_count = |count: &str| {
        count.split_once(' ').is_some_and(|(count, what)| {
            count.parse::<u64>().is_ok()
                && (RAN.contains(&what)
                    || SKIPPED.contains(&what)
                    || OTHER_COUNTS.contains(&what)
                    || what.starts_with("subtests ")
                    || what.starts_with("rerun"))
        })
    };
    (counts == "no tests ran" || counts.split(", ").all(is_a_count))
        .then(|| Counted::from_words(number, counts.split(", "), &RAN, &SKIPPED))
}

fn place_in_a_file(line: &str) -> Option<Place> {
    let (file, after) = line
        .trim()
        .strip_prefix("File \"")?
        .split_once("\", line ")?;
    let line = after.split(',').next()?.parse().ok()?;
    Some(Place {
        file: file.to_owned(),
        line,
    })
}

fn frame(line: &str) -> Option<Place> {
    if line.starts_with(char::is_whitespace) {
        return place_in_a_file(line);
    }
    let line = line.trim_end();
    let at = line
        .split_once(": ")
        .map(|(at, _)| at)
        .or_else(|| line.strip_suffix(':'))?;
    let (file, line) = at.rsplit_once(':')?;
    Some(Place {
        file: file.to_owned(),
        line: line.parse().ok()?,
    })
    .filter(|place| !place.file.is_empty())
}

impl Block {
    fn headed(heading: &str, number: usize) -> Block {
        Block {
            heading: heading.to_owned(),
            first_line: number,
            last_line: number,
            message: Excerpt::default(),
            indent: None,
            frames: Vec::new(),
            is_past_the_traceback: false,
        }
    }

    fn goes_on(&mut self, number: usize, line: &str) {
        self.last_line = number;
        if banner(line, '-').is_some_and(|title| title.starts_with("Captured ")) {
            self.is_past_the_traceback = true;
        }
        if self.is_past_the_traceback {
            return;
        }
        if ANOTHER_EXCEPTION_FOLLOWS.contains(&line.trim()) {
            self.message = Excerpt::default();
            self.indent = None;
            self.frames.clear();
        } else if let Some(said) = line
            .strip_prefix('E')
            .filter(|said| said.is_empty() || said.starts_with(' '))
        {
            self.frames.extend(place_in_a_file(said));
            let spaces = said.len() - said.trim_start().len();
            let indent = *self.indent.get_or_insert(spaces);
            self.message.push(&said[spaces.min(indent)..]);
        } else {
            self.frames.extend(frame(line));
        }
    }
}

fn name_and_reason(line: &str) -> (&str, Option<&str>) {
    let line = line.trim_end();
    let split = |at: &str, kept: usize| {
        line.find(at)
            .map(|found| (&line[..found + kept], Some(&line[found + at.len()..])))
    };
    let plain = split(" - ", 0);
    let has_parameters = plain.map_or(line, |(name, _)| name).contains('[');
    if has_parameters {
        split("] - ", 1).unwrap_or((line, None))
    } else {
        plain.unwrap_or((line, None))
    }
}

impl Listed {
    fn parse(number: usize, line: &str) -> Option<Listed> {
        let (subtest, after) = if let Some(after) = line.strip_prefix("SUBFAILED") {
            let id = after[..after.find("::")?].rfind(' ')? + 1;
            (after[..id].trim(), &after[id..])
        } else {
            let after = line
                .strip_prefix("FAILED ")
                .or_else(|| line.strip_prefix("ERROR "))?;
            ("", after)
        };
        let (id, reason) = name_and_reason(after);
        let joined = |one: &str, other: &str| format!("{one} {other}").trim_end().to_owned();
        let (file, headings) = match id.split_once("::") {
            Some((file, test)) => {
                let test = match test.split_once('[') {
                    Some((test, parameters)) => {
                        format!("{}[{parameters}", test.replace("::", "."))
                    }
                    None => test.replace("::", "."),
                };
                let heading = joined(&test, subtest);
                let of_a_docstring = format!("[doctest] {heading}");
                (file, [heading, of_a_docstring])
            }
            None => (id, [format!("ERROR collecting {id}"), id.to_owned()]),
        };
        Some(Listed {
            on: number,
            is_an_error: line.starts_with("ERROR "),
            name: joined(id, subtest),
            file: file.to_owned(),
            headings,
            reason: reason.map(str::to_owned),
        })
    }

    fn is_of(&self, block: &Block) -> bool {
        let around_the_test = block
            .heading
            .strip_prefix("ERROR at ")
            .and_then(|at| at.split_once(" of "));
        let heading = match around_the_test {
            Some((_, test)) if self.is_an_error => test,
            Some(_) => return false,
            None if self.is_an_error && self.name.contains("::") => return false,
            None => &block.heading,
        };
        self.headings.iter().any(|expected| expected == heading)
    }

    fn block_among(&self, blocks: &mut Vec<Block>) -> Option<Block> {
        let place = |block: &Block| where_a_test_failed(Some(&self.file), &block.frames);
        let fits = |block: &Block| self.is_of(block);
        let in_its_file = blocks.iter().position(|block| {
            fits(block) && place(block).is_some_and(|place| place.file == self.file)
        });
        let at = in_its_file.or_else(|| blocks.iter().position(fits))?;
        Some(blocks.remove(at))
    }

    fn into_failure(self, blocks: &mut Vec<Block>) -> Shown {
        let block = self.block_among(blocks);
        let mut on = Vec::new();
        let mut at = None;
        let mut message = Vec::new();
        if let Some(block) = block {
            on.push(block.first_line..=block.last_line);
            at = where_a_test_failed(Some(&self.file), &block.frames);
            message = block.message.into_lines();
        }
        on.push(self.on..=self.on);
        if message.is_empty() {
            message.extend(self.reason);
        }
        Shown {
            on,
            failure: Failure {
                name: self.name,
                package: None,
                at,
                message,
            },
            found_in: FoundIn::Test {
                binary: Some(self.file),
            },
        }
    }
}

impl Block {
    fn into_failure(self) -> Shown {
        let failure = Failure {
            name: self.heading,
            package: None,
            at: where_a_test_failed(None, &self.frames),
            message: self.message.into_lines(),
        };
        Shown::of_a_test(self.first_line..=self.last_line, None, failure)
    }
}

impl Run for Pytest {
    const PRINTS_ALL_BETWEEN_ITS_ENDS: bool = true;

    fn begins(line: &str) -> bool {
        banner(line, '=') == Some("test session starts")
    }

    fn ends_with(&mut self, number: usize, line: &str) -> bool {
        if let Some(counted) = totals(number, line) {
            self.counted = Some(counted);
            return true;
        }
        if let Some(title) = banner(line, '=') {
            self.section = match title {
                "FAILURES" | "ERRORS" => Section::Failures,
                "short test summary info" => {
                    self.lists_failures = true;
                    Section::Summary
                }
                _ => Section::Other,
            };
            return false;
        }
        match self.section {
            Section::Other => {}
            Section::Summary => self.listed.extend(Listed::parse(number, line)),
            Section::Failures => {
                if let Some(heading) = banner(line, '_') {
                    self.blocks.push(Block::headed(heading, number));
                } else if let Some(block) = self.blocks.last_mut() {
                    block.goes_on(number, line);
                }
            }
        }
        false
    }

    fn found(mut self) -> Option<Found> {
        let failures: Vec<Shown> = if self.lists_failures {
            self.listed
                .into_iter()
                .map(|listed| listed.into_failure(&mut self.blocks))
                .collect()
        } else {
            self.blocks.into_iter().map(Block::into_failure).collect()
        };
        (!failures.is_empty() || self.counted.is_some()).then(|| Found {
            failures,
            counted: self.counted.into_iter().collect(),
            ..Found::default()
        })
    }
}
